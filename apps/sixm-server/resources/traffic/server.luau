--!strict
-- Asked for when a game says its mode, which it does on connecting.
net.on("sixm:mode", function(src: number)
	net.emit(src, "sixm:traffic", true)
end)

on("resource_started", function()
	emit("traffic:enabled", true)
	net.emit(-1, "sixm:traffic", true)
end)

on("resource_stopping", function()
	emit("traffic:enabled", false)
	net.emit(-1, "sixm:traffic", false)
end)
