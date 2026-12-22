//! Walks every proc body and var initializer, and records who calls what and who uses which variable.
//!
//! Adapted from `find_references.rs` in SpacemanDMM's dm-langserver
//! (Copyright (C) 2017-2026 Tad Hardesty and contributors, GPL-3.0-or-later).
//! That version records where a symbol is used; this one records which proc
//! used it, and what the call can reach.

use std::collections::HashMap;

use dm::Location;
use dm::ast::*;
use dm::objtree::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `x.foo()`, or `foo()` on src. Runs the override of the object's real type.
    Call,
    /// A global proc.
    Global,
    /// `..()`
    Super,
    /// `.()`
    Itself,
    /// `new /some/type()`
    New,
    /// The proc is named but not called here: `nameof(x::foo())`, `/obj/proc/foo`.
    Ref,
    /// `call(x, "name")()` or `new some_var()`: only known when it runs.
    Dynamic,
}

/// The names of dynamic edges that don't have one.
pub const UNKNOWN_CALL: &str = "call";
pub const UNKNOWN_NEW: &str = "new";

impl Kind {
    pub const ALL: [Kind; 7] = [
        Kind::Call,
        Kind::Global,
        Kind::Super,
        Kind::Itself,
        Kind::New,
        Kind::Ref,
        Kind::Dynamic,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Kind::Call => "call",
            Kind::Global => "global",
            Kind::Super => "super",
            Kind::Itself => "self",
            Kind::New => "new",
            Kind::Ref => "ref",
            Kind::Dynamic => "dynamic",
        }
    }

    pub fn from_name(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == name)
    }

    /// Whether an override on a subtype of the receiver may run instead.
    pub fn dispatches(self) -> bool {
        matches!(self, Kind::Call | Kind::Ref)
    }
}

pub struct Edge<'o> {
    /// The type whose code this is.
    pub src_type: TypeRef<'o>,
    /// The calling proc, or None in a var initializer.
    pub src: Option<ProcRef<'o>>,
    pub kind: Kind,
    pub name: &'o str,
    /// The definition found from the declared type, or None if there isn't one.
    pub dst: Option<ProcRef<'o>>,
    /// The declared type the proc was looked up on.
    pub recv: Option<TypeRef<'o>>,
    pub location: Location,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    /// `x = 1`
    Set,
    /// `x += 1`, `x++` or `x[key] = 1`
    Change,
}

impl Access {
    pub fn name(self) -> &'static str {
        match self {
            Access::Read => "read",
            Access::Set => "set",
            Access::Change => "change",
        }
    }

    pub fn from_name(name: &str) -> Option<Access> {
        [Access::Read, Access::Set, Access::Change].into_iter().find(|a| a.name() == name)
    }
}

/// A use of a variable of a type, or of a global one. Local variables aren't recorded.
pub struct VarUse<'o> {
    pub src_type: TypeRef<'o>,
    pub src: Option<ProcRef<'o>>,
    pub access: Access,
    pub name: &'o str,
    /// The type that declares it, or None if the source doesn't tell.
    pub on: Option<TypeRef<'o>>,
    /// The declared type it was looked up on.
    pub recv: Option<TypeRef<'o>>,
    pub location: Location,
}

#[derive(Default)]
pub struct Found<'o> {
    pub edges: Vec<Edge<'o>>,
    pub uses: Vec<VarUse<'o>>,
}

pub fn walk(tree: &ObjectTree) -> Found<'_> {
    let mut found = Found::default();
    for ty in tree.iter_types() {
        for (name, var) in ty.get().vars.iter() {
            if let Some(expr) = &var.value.expression {
                let mut walk = Walk::new(&mut found, tree, ty, None);
                let hint = ty
                    .get_var_declaration(name)
                    .and_then(|decl| walk.static_type(decl.var_type.type_path.as_slice()).basic());
                walk.expression(var.value.location, expr, hint);
            }
        }
        for proc in ty.iter_self_procs() {
            if let Some(code) = &proc.get().code {
                Walk::new(&mut found, tree, ty, Some(proc)).run(proc, code);
            }
        }
    }
    found
}

#[derive(Debug, Clone)]
enum StaticType<'o> {
    None,
    Type(TypeRef<'o>),
    List {
        list: TypeRef<'o>,
        keys: Box<StaticType<'o>>,
    },
}

impl<'o> StaticType<'o> {
    fn basic(&self) -> Option<TypeRef<'o>> {
        match *self {
            StaticType::None => None,
            StaticType::Type(t) => Some(t),
            StaticType::List { list, .. } => Some(list),
        }
    }
}

struct Walk<'e, 'o> {
    found: &'e mut Found<'o>,
    tree: &'o ObjectTree,
    ty: TypeRef<'o>,
    proc: Option<ProcRef<'o>>,
    locals: HashMap<&'o str, StaticType<'o>>,
    /// What each local that was declared so far replaced, to put back when its block ends.
    replaced: Vec<(&'o str, Option<StaticType<'o>>)>,
}

impl<'e, 'o> Walk<'e, 'o> {
    fn new(
        found: &'e mut Found<'o>,
        tree: &'o ObjectTree,
        ty: TypeRef<'o>,
        proc: Option<ProcRef<'o>>,
    ) -> Self {
        let mut locals = HashMap::new();
        locals.insert("global", StaticType::Type(tree.root()));
        if proc.is_some() {
            locals.insert("args", StaticType::Type(tree.expect("/list")));
            locals.insert("usr", StaticType::Type(tree.expect("/mob")));
        }
        if !ty.is_root() {
            locals.insert("src", StaticType::Type(ty));
        }
        Walk {
            found,
            tree,
            ty,
            proc,
            locals,
            replaced: Vec::new(),
        }
    }

    fn edge(
        &mut self,
        location: Location,
        kind: Kind,
        name: &'o str,
        dst: Option<ProcRef<'o>>,
        recv: Option<TypeRef<'o>>,
    ) {
        self.found.edges.push(Edge {
            src_type: self.ty,
            src: self.proc,
            kind,
            name,
            dst,
            recv,
            location,
        });
    }

    fn declare(&mut self, name: &'o str, ty: StaticType<'o>) {
        let old = self.locals.insert(name, ty);
        self.replaced.push((name, old));
    }

    /// Forgets the locals declared since `replaced` was this long.
    fn leave(&mut self, scope: usize) {
        for (name, old) in self.replaced.drain(scope..).rev() {
            match old {
                Some(ty) => self.locals.insert(name, ty),
                None => self.locals.remove(name),
            };
        }
    }

    fn run(&mut self, proc: ProcRef<'o>, code: &'o Block) {
        for param in proc.get().parameters.iter() {
            let ty = self.static_type(param.var_type.type_path.as_slice());
            if let Some(expr) = &param.default {
                self.expression(param.location, expr, ty.basic());
            }
            self.declare(&param.name, ty);
        }
        self.block(code);
    }

    fn block(&mut self, block: &'o Block) {
        let scope = self.replaced.len();
        for stmt in block.iter() {
            self.statement(stmt.location, &stmt.elem);
        }
        self.leave(scope);
    }

    fn maybe(&mut self, location: Location, expr: &'o Option<Expression>) {
        if let Some(expr) = expr {
            self.expression(location, expr, None);
        }
    }

    fn statement(&mut self, location: Location, statement: &'o Statement) {
        let scope = self.replaced.len();
        self.parts(location, statement);
        // `for(var/x in y)` declares x for the loop only; a plain `var/x` lasts until the block ends.
        if !matches!(statement, Statement::Var(_) | Statement::Vars(_)) {
            self.leave(scope);
        }
    }

    fn parts(&mut self, location: Location, statement: &'o Statement) {
        match statement {
            Statement::Expr(expr) | Statement::Throw(expr) | Statement::Del(expr) => {
                self.expression(location, expr, None);
            },
            Statement::Return(expr) | Statement::Crash(expr) => self.maybe(location, expr),
            Statement::While { condition, block } => {
                self.expression(condition.location, &condition.elem, None);
                self.block(block);
            },
            Statement::DoWhile { block, condition } => {
                self.block(block);
                self.expression(condition.location, &condition.elem, None);
            },
            Statement::If { arms, else_arm } => {
                for (condition, block) in arms.iter() {
                    self.expression(condition.location, &condition.elem, None);
                    self.block(block);
                }
                if let Some(block) = else_arm {
                    self.block(block);
                }
            },
            Statement::ForInfinite { block } => self.block(block),
            Statement::ForLoop {
                init,
                test,
                inc,
                block,
            } => {
                if let Some(init) = init {
                    self.statement(location, init);
                }
                if let Some(test) = test {
                    self.expression(location, test, None);
                }
                if let Some(inc) = inc {
                    self.statement(location, inc);
                }
                self.block(block);
            },
            Statement::ForList(for_list) => {
                if let Some(in_list) = &for_list.in_list {
                    self.expression(location, in_list, None);
                }
                self.loop_var(location, &for_list.var_type, &for_list.name);
                self.block(&for_list.block);
            },
            Statement::ForKeyValue(for_kv) => {
                if let Some(in_list) = &for_kv.in_list {
                    self.expression(location, in_list, None);
                }
                self.loop_var(location, &for_kv.var_type, &for_kv.key);
                // The value in `for(var/k, v in L)` has no type in DM.
                self.declare(&for_kv.value, StaticType::None);
                self.block(&for_kv.block);
            },
            Statement::ForRange(for_range) => {
                self.expression(location, &for_range.end, None);
                if let Some(step) = &for_range.step {
                    self.expression(location, step, None);
                }
                match &for_range.var_type {
                    Some(var_type) => {
                        self.local(location, var_type, &for_range.name, Some(&for_range.start));
                    },
                    None => {
                        self.expression(location, &for_range.start, None);
                        self.ident(location, &for_range.name, Access::Set);
                    },
                }
                self.block(&for_range.block);
            },
            Statement::Var(var) => {
                self.local(location, &var.var_type, &var.name, var.value.as_ref());
            },
            Statement::Vars(vars) => {
                for var in vars.iter() {
                    self.local(location, &var.var_type, &var.name, var.value.as_ref());
                }
            },
            Statement::Spawn { delay, block } => {
                self.maybe(location, delay);
                self.block(block);
            },
            Statement::Switch {
                input,
                cases,
                default,
            } => {
                self.expression(location, input, None);
                for (case, block) in cases.iter() {
                    for part in case.elem.iter() {
                        match part {
                            Case::Exact(expr) => {
                                self.expression(case.location, expr, None);
                            },
                            Case::Range(start, end) => {
                                self.expression(case.location, start, None);
                                self.expression(case.location, end, None);
                            },
                        }
                    }
                    self.block(block);
                }
                if let Some(block) = default {
                    self.block(block);
                }
            },
            Statement::TryCatch {
                try_block,
                catch_params,
                catch_block,
            } => {
                self.block(try_block);
                for caught in catch_params.iter() {
                    let Some((name, mut path)) = caught.as_slice().split_last() else {
                        continue;
                    };
                    if let Some((first, rest)) = path.split_first()
                        && &**first == "var"
                    {
                        path = rest;
                    }
                    let ty = self.static_type(path);
                    self.declare(name, ty);
                }
                self.block(catch_block);
            },
            Statement::Label { block, .. } => self.block(block),
            Statement::Setting { .. }
            | Statement::Continue(_)
            | Statement::Break(_)
            | Statement::Goto(_) => {},
        }
    }

    fn local(
        &mut self,
        location: Location,
        var_type: &'o VarType,
        name: &'o str,
        value: Option<&'o Expression>,
    ) {
        let ty = self.static_type(var_type.type_path.as_slice());
        if let Some(expr) = value {
            self.expression(location, expr, ty.basic());
        }
        self.declare(name, ty);
    }

    /// The variable of `for(var/x in y)`, or of `for(x in y)`, which sets one that exists.
    fn loop_var(&mut self, location: Location, var_type: &'o Option<VarType>, name: &'o str) {
        match var_type {
            Some(var_type) => self.local(location, var_type, name, None),
            None => {
                self.ident(location, name, Access::Set);
            },
        }
    }

    /// `hint` is the type a bare `new` would create here.
    fn expression(
        &mut self,
        location: Location,
        expression: &'o Expression,
        hint: Option<TypeRef<'o>>,
    ) -> StaticType<'o> {
        self.expression_for(location, expression, hint, Access::Read)
    }

    /// `access` is what happens to the value: `x.y = 1` sets y, and only reads x.
    fn expression_for(
        &mut self,
        location: Location,
        expression: &'o Expression,
        hint: Option<TypeRef<'o>>,
        access: Access,
    ) -> StaticType<'o> {
        match expression {
            Expression::Base { term, follow } => {
                // What happens to the part that comes before `follow[next]`.
                let access = |next: usize| {
                    let rest = &follow[next..];
                    let indexes = rest.iter().take_while(|f| matches!(f.elem, Follow::Index(..)));
                    let indexes = indexes.count();
                    match rest.get(indexes).map(|f| &f.elem) {
                        None if indexes == 0 || access == Access::Read => access,
                        None => Access::Change,
                        Some(Follow::Unary(
                            UnaryOp::PreIncr
                            | UnaryOp::PostIncr
                            | UnaryOp::PreDecr
                            | UnaryOp::PostDecr,
                        )) => Access::Change,
                        Some(_) => Access::Read,
                    }
                };
                let hint = if follow.is_empty() { hint } else { None };
                let mut ty = self.term(term.location, &term.elem, hint, access(0));
                // `/obj/item::foo()` looks foo up on the path itself.
                if let (Term::Prefab(prefab), Some(first)) = (&term.elem, follow.first())
                    && matches!(first.elem, Follow::StaticField(_) | Follow::ProcReference(_))
                    && let Some(NavigatePathResult::Type(on)) =
                        self.ty.navigate_path(prefab.path.as_slice())
                {
                    ty = StaticType::Type(on);
                }
                // The object that `vars` belongs to, right after `x.vars`.
                let mut vars_of = match &term.elem {
                    Term::Ident(name) if &**name == "vars" => StaticType::Type(self.ty),
                    _ => StaticType::None,
                };
                for (i, each) in follow.iter().enumerate() {
                    // x.vars["y"]
                    if let Follow::Index(_, key) = &each.elem
                        && let Some(Term::String(name)) = key.as_term()
                        && let before = i.checked_sub(1).map(|i| &follow[i].elem)
                        && match before {
                            None => matches!(&term.elem, Term::Ident(name) if &**name == "vars"),
                            Some(before) => is_vars(before),
                        }
                    {
                        self.field(each.location, vars_of.basic(), name, access(i + 1));
                    }
                    if is_vars(&each.elem) {
                        vars_of = ty.clone();
                    }
                    ty = self.follow(each.location, ty, &each.elem, access(i + 1));
                }
                ty
            },
            Expression::BinaryOp { op, lhs, rhs } => {
                // var/datum/thing/T = cache[key] || new
                let hint = if *op == BinaryOp::Or { hint } else { None };
                self.expression(location, lhs, hint);
                self.expression(location, rhs, hint);
                StaticType::None
            },
            Expression::AssignOp { op, lhs, rhs } => {
                let access = match op {
                    AssignOp::Assign | AssignOp::AssignInto => Access::Set,
                    _ => Access::Change,
                };
                let lhs = self.expression_for(location, lhs, None, access);
                self.expression(location, rhs, lhs.basic())
            },
            Expression::TernaryOp { cond, if_, else_ } => {
                self.expression(location, cond, None);
                let ty = self.expression(location, if_, hint);
                self.expression(location, else_, hint);
                ty
            },
        }
    }

    fn ident(&mut self, location: Location, name: &'o str, access: Access) -> StaticType<'o> {
        if let Some(ty) = self.locals.get(name) {
            return ty.clone();
        }
        // `.` is the return value.
        if name == "." {
            return StaticType::None;
        }
        let root = self.tree.root();
        let on = match declared(self.ty, name) {
            None if declared(root, name).is_some() => root,
            _ => self.ty,
        };
        self.field(location, Some(on), name, access)
    }

    fn field(
        &mut self,
        location: Location,
        recv: Option<TypeRef<'o>>,
        name: &'o str,
        access: Access,
    ) -> StaticType<'o> {
        let found = recv.and_then(|recv| declared(recv, name));
        self.found.uses.push(VarUse {
            src_type: self.ty,
            src: self.proc,
            access,
            name,
            on: found.map(|(on, _)| on),
            recv,
            location,
        });
        match found {
            Some((_, decl)) => self.static_type(decl.var_type.type_path.as_slice()),
            None => StaticType::None,
        }
    }

    fn term(
        &mut self,
        location: Location,
        term: &'o Term,
        hint: Option<TypeRef<'o>>,
        access: Access,
    ) -> StaticType<'o> {
        match term {
            Term::Null
            | Term::Int(_)
            | Term::Float(_)
            | Term::String(_)
            | Term::Resource(_)
            | Term::As(_)
            | Term::__TYPE__
            | Term::__PROC__ => {},
            Term::__IMPLIED_TYPE__ => return hint.map_or(StaticType::None, StaticType::Type),

            Term::Expr(expr) => return self.expression_for(location, expr, hint, access),
            Term::Prefab(prefab) => {
                self.prefab(location, prefab);
            },
            Term::InterpString(_, parts) => {
                for (expr, _) in parts.iter() {
                    self.maybe(location, expr);
                }
            },
            Term::Ident(name) => return self.ident(location, name, access),
            Term::GlobalIdent(name) => {
                return self.field(location, Some(self.tree.root()), name, access);
            },

            Term::Call(name, args) => {
                let dst = self
                    .ty
                    .get_proc(name)
                    .or_else(|| self.tree.root().get_proc(name));
                let kind = match dst {
                    Some(proc) if proc.ty().is_root() => Kind::Global,
                    _ => Kind::Call,
                };
                self.edge(location, kind, name, dst, Some(self.ty));
                self.arguments(location, args);
            },
            Term::GlobalCall(name, args) => {
                let root = self.tree.root();
                self.edge(location, Kind::Global, name, root.get_proc(name), Some(root));
                self.arguments(location, args);
            },
            Term::SelfCall(args) => {
                self.edge(location, Kind::Itself, ".", self.proc, Some(self.ty));
                self.arguments(location, args);
            },
            Term::ParentCall(args) => {
                let dst = self.proc.and_then(ProcRef::parent_proc);
                self.edge(location, Kind::Super, "..", dst, Some(self.ty));
                self.arguments(location, args);
            },
            Term::DynamicCall(target, args) => {
                // `call(x, "foo")()` at least gives the name.
                let name = match target.last().and_then(Expression::as_term) {
                    Some(Term::String(name)) => name.rsplit('/').next().unwrap_or(name),
                    _ => UNKNOWN_CALL,
                };
                self.edge(location, Kind::Dynamic, name, None, None);
                self.arguments(location, target);
                self.arguments(location, args);
            },
            Term::ExternalCall {
                library,
                function,
                args,
            } => {
                if let Some(library) = library {
                    self.expression(location, library, None);
                }
                self.expression(location, function, None);
                self.arguments(location, args);
            },

            Term::NewImplicit { args } => return self.new_object(location, hint, args),
            Term::NewPrefab { prefab, args } => {
                let ty = self.prefab(location, prefab);
                return self.new_object(location, ty, args);
            },
            // `new x.y()`, where y holds the type.
            Term::NewMiniExpr { expr, args } => {
                let mut ty = self.ident(location, &expr.ident, Access::Read);
                for field in expr.fields.iter() {
                    ty = self.field(location, ty.basic(), &field.ident, Access::Read);
                }
                self.edge(location, Kind::Dynamic, UNKNOWN_NEW, None, None);
                if let Some(args) = args {
                    self.arguments(location, args);
                }
            },

            Term::List(args) => {
                self.arguments(location, args);
                return StaticType::List {
                    list: self.tree.expect("/list"),
                    keys: Box::new(StaticType::None),
                };
            },
            Term::Locate { args, in_list } | Term::Input { args, in_list, .. } => {
                self.arguments(location, args);
                if let Some(expr) = in_list {
                    self.expression(location, expr, None);
                }
            },
            Term::Pick(args) => {
                for (weight, value) in args.iter() {
                    self.maybe(location, weight);
                    self.expression(location, value, None);
                }
            },
        }
        StaticType::None
    }

    fn new_object(
        &mut self,
        location: Location,
        ty: Option<TypeRef<'o>>,
        args: &'o Option<Box<[Expression]>>,
    ) -> StaticType<'o> {
        // A type without any New() has nothing to call, so it gets no edge.
        if let Some(ty) = ty
            && let Some(proc) = ty.get_proc("New")
        {
            self.edge(location, Kind::New, "New", Some(proc), Some(ty));
        }
        if let Some(args) = args {
            self.arguments(location, args);
        }
        ty.map_or(StaticType::None, StaticType::Type)
    }

    fn prefab(&mut self, location: Location, prefab: &'o Prefab) -> Option<TypeRef<'o>> {
        let on = match self.ty.navigate_path(prefab.path.as_slice())? {
            NavigatePathResult::ProcPath(proc, _) => {
                let ty = proc.ty();
                // The lookup may have found an inherited proc; keep the type that was written.
                let recv = self.written_type(prefab).unwrap_or(ty);
                let (_, name) = prefab.path.as_slice().last()?;
                self.edge(location, Kind::Ref, name, Some(proc), Some(recv));
                return Some(ty);
            },
            NavigatePathResult::Type(ty) | NavigatePathResult::ProcGroup(ty, _) => ty,
        };
        for (key, expr) in prefab.vars.iter() {
            let hint = self.field(location, Some(on), key, Access::Set).basic();
            self.expression(location, expr, hint);
        }
        Some(on)
    }

    /// The `/obj/item` part of `/obj/item/proc/foo`.
    fn written_type(&self, prefab: &'o Prefab) -> Option<TypeRef<'o>> {
        let path = prefab.path.as_slice();
        let end = path
            .iter()
            .position(|(_, name)| matches!(&**name, "proc" | "verb"))?;
        if end == 0 {
            // `.proc/foo` starts from src; `/proc/foo` from the root.
            return match path[0].0 {
                PathOp::Slash => Some(self.tree.root()),
                _ => None,
            };
        }
        match self.ty.navigate_path(&path[..end])? {
            NavigatePathResult::Type(ty) => Some(ty),
            _ => None,
        }
    }

    fn follow(
        &mut self,
        location: Location,
        lhs: StaticType<'o>,
        rhs: &'o Follow,
        access: Access,
    ) -> StaticType<'o> {
        match rhs {
            Follow::Unary(_) => StaticType::None,
            Follow::Index(_, expr) => {
                self.expression(location, expr, None);
                match lhs {
                    StaticType::List { keys, .. } => *keys,
                    _ => StaticType::None,
                }
            },
            Follow::Field(_, name) | Follow::StaticField(name) => {
                self.field(location, lhs.basic(), name, access)
            },
            Follow::Call(_, name, args) => {
                self.member(location, Kind::Call, &lhs, name);
                self.arguments(location, args);
                StaticType::None
            },
            Follow::ProcReference(name) => {
                self.member(location, Kind::Ref, &lhs, name);
                StaticType::None
            },
        }
    }

    fn member(&mut self, location: Location, kind: Kind, lhs: &StaticType<'o>, name: &'o str) {
        let recv = lhs.basic();
        // The lookup goes on to the global procs, which can't be called on an object.
        let dst = recv
            .and_then(|ty| ty.get_proc(name))
            .filter(|proc| !proc.ty().is_root() || recv.is_some_and(|ty| ty.is_root()));
        let kind = match dst {
            Some(proc) if proc.ty().is_root() && kind == Kind::Call => Kind::Global,
            _ => kind,
        };
        self.edge(location, kind, name, dst, recv);
    }

    fn arguments(&mut self, location: Location, args: &'o [Expression]) {
        for arg in args {
            // foo(name = value): only the value is an expression.
            if let Expression::AssignOp {
                op: AssignOp::Assign,
                lhs,
                rhs,
            } = arg
                && matches!(lhs.as_term(), Some(Term::Ident(_) | Term::String(_)))
            {
                self.expression(location, rhs, None);
            } else {
                self.expression(location, arg, None);
            }
        }
    }

    fn static_type(&self, mut path: &[Ident]) -> StaticType<'o> {
        while let Some((first, rest)) = path.split_first()
            && matches!(
                &**first,
                "static"
                    | "global"
                    | "const"
                    | "tmp"
                    | "final"
                    | "SpacemanDMM_final"
                    | "SpacemanDMM_private"
                    | "SpacemanDMM_protected"
            )
        {
            path = rest;
        }
        match path.split_first() {
            None => StaticType::None,
            Some((first, rest)) if &**first == "list" => StaticType::List {
                list: self.tree.expect("/list"),
                keys: Box::new(self.static_type(rest)),
            },
            Some(_) => match self.tree.type_by_path(path) {
                Some(ty) => StaticType::Type(ty),
                None => StaticType::None,
            },
        }
    }
}

fn is_vars(follow: &Follow) -> bool {
    matches!(follow, Follow::Field(_, name) if &**name == "vars")
}

/// Finds a variable and the type that declares it. Objects don't have the global ones.
fn declared<'o>(on: TypeRef<'o>, name: &str) -> Option<(TypeRef<'o>, &'o VarDeclaration)> {
    let mut current = Some(on);
    while let Some(ty) = current {
        if ty.is_root() && !on.is_root() {
            return None;
        }
        if let Some(var) = ty.get().vars.get(name)
            && let Some(decl) = &var.declaration
        {
            return Some((ty, decl));
        }
        current = ty.parent_type();
    }
    None
}
