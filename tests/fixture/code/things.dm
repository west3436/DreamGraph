/obj/thing
	var/health = 10
	var/obj/thing/friend
	var/list/obj/thing/others = list()
	var/obj/thing/made = new /obj/thing/fragile(null)

/obj/thing/New(loc)
	..()
	setup()

/obj/thing/proc/setup()
	return

/obj/thing/proc/damage(amount, mob/user)
	health -= amount
	if(health <= 0)
		destroy()

/obj/thing/proc/destroy()
	del(src)

/obj/thing/fragile/damage(amount, mob/user)
	announce("ow")
	..()

/obj/thing/fragile/glass/damage(amount, mob/user)
	. = ..()
	shatter()

/obj/thing/fragile/glass/proc/shatter()
	return

// A second definition on the same type replaces the first, which only ..() reaches.
/obj/thing/fragile/glass/shatter()
	..()

/obj/thing/sturdy/damage(amount, mob/user)
	return

/obj/thing/proc/fight()
	friend.damage(2)
	friend?.friend.damage(3)
	for(var/obj/thing/other in others)
		other.damage(4)
	others[1].destroy()

/obj/thing/fragile/proc/hit_glass(obj/thing/fragile/glass/target)
	target.damage(5)
	HURT(target)

/obj/thing/fragile/proc/hit_fragile(obj/thing/fragile/target)
	target.damage(6)

/obj/thing/proc/by_string()
	call(src, "damage")()

/obj/thing/Click()
	return
