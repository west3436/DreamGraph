/proc/announce(message)
	world << message

/proc/start()
	var/obj/thing/sturdy/S = new
	S.damage(1)
	announce("[make_text()]")

/proc/make_text()
	return "text"

/proc/by_name(obj/thing/T, name)
	schedule(T, nameof(T::destroy()))
	schedule(T, /obj/thing/proc/setup)
	call(T, name)()
	var/kind = /obj/thing
	new kind(null)

/proc/schedule(target, callback)
	return

/proc/loose(thing)
	thing:damage(1)

/proc/recurse(n)
	if(n > 0)
		.(n - 1)

/mob/proc/setup()
	return
