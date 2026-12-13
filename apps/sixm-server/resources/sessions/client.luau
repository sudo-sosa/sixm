--!strict
-- Client helpers for special small sessions: teleport to the session spot and
-- show short HUD notifications for countdowns and status updates.

local function valid_coord(v: any): boolean
	return type(v) == "number" and v == v and math.abs(v) < 100000
end

net.on("sessions:tp", function(x: any, y: any, z: any)
	if not (valid_coord(x) and valid_coord(y) and valid_coord(z)) then
		return
	end
	if teleport.busy() then
		ui.notify("Teleport busy, try again", 2000)
		return
	end
	teleport.to(x, y, z)
	ui.notify("Moved to session spot", 2000)
end)

net.on("sessions:notify", function(text: any, ms: any)
	if type(text) ~= "string" or text == "" then
		return
	end
	local duration = if type(ms) == "number" and ms >= 500 and ms <= 15000 then ms else 2500
	ui.notify(text, duration)
end)
