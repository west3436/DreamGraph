/obj/box
	var/welded = 0
	var/list/parts = list()
	var/count

/obj/box/crate
	welded = 1

/obj/valve
	var/welded = 2

/var/total = 0

/obj/box/proc/weld(obj/box/other, obj/valve/V)
	src.welded = !src.welded
	if(welded && !other.welded)
		count++
		other.count += 2
	V.welded = 1
	parts["a"] = 1
	parts["b"]++
	total = parts.len
	for(var/count in parts)
		count = null
	if(total)
		var/welded = 5
		total = welded
	return "is [count ? "x" : "y"] and [welded]"

/obj/box/crate/proc/pry(obj/box/box, thing, obj/box/bag/bag)
	welded = 0
	box.welded = 0
	bag.welded = 0
	thing:welded = 0
	box.vars["welded"] = 0
	new /obj/box/crate{welded = 0}(null)
	for(welded in list(1, 2))
		return

/obj/box/bag/New()
	..()
	if(welded)
		total++

/obj/box/var/kind = /obj/valve

/obj/box/proc/unpack(obj/box/other)
	new kind(null)
	return new other.kind(null)

/proc/unweld(obj/O, mob/M)
	O:welded = 0
	M:welded = 0

/obj/box/crate/small
