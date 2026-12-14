--!strict
-- Private and themed small sessions in isolated zones (>= 2000).
-- Capped at 6 players per session so every room stays in the server's
-- full-rate small-session feed without client updates.

local MAX_PLAYERS = 6
local SESSION_ZONE_BASE = 2000

type Pos = { x: number, y: number, z: number }
type Preset = { name: string, pvp: boolean, traffic: boolean }
type Session = {
	id: number,
	zone: number,
	preset: string,
	host: number,
	pin: string?,
	pvp: boolean,
	traffic: boolean,
	spot: Pos?,
	members: { [number]: boolean },
	order: { number },
	invited: { [number]: boolean },
	timer: number?,
}

local PRESETS: { [string]: Preset } = {
	coop = { name = "coop", pvp = true, traffic = true },
	freeroam = { name = "coop", pvp = true, traffic = true },
	meet = { name = "meet", pvp = false, traffic = false },
	carmeet = { name = "meet", pvp = false, traffic = false },
	cruise = { name = "cruise", pvp = false, traffic = false },
	race = { name = "cruise", pvp = false, traffic = false },
	pvp = { name = "pvp", pvp = true, traffic = false },
}

local sessions: { [number]: Session } = {}
local member_session: { [number]: Session } = {}
local next_id = 1
local main_traffic = true

on("traffic:enabled", function(enabled: any)
	if type(enabled) == "boolean" then
		main_traffic = enabled
	end
end)

local function sys(to: number, text: string)
	if to == 0 then
		print(text)
	else
		net.emit(to, "chat:add", { kind = "system", text = text })
	end
end

local function tell_session(s: Session, text: string)
	for _, id in s.order do
		if player(id) then
			sys(id, text)
		end
	end
end

local function member_count(s: Session): number
	return #s.order
end

local function clear_session_timer(s: Session)
	if s.timer then
		clear_timer(s.timer)
		s.timer = nil
	end
end

local function find_player(who: string): (number?, string?)
	local numeric = tonumber((who:gsub("^#", "")))
	if numeric and player(numeric) then
		return numeric, nil
	end
	local low = who:lower()
	local exact, starts = {}, {}
	for _, p in players() do
		local pname = p.name:lower()
		if pname == low then
			table.insert(exact, p.id)
		elseif pname:sub(1, #low) == low then
			table.insert(starts, p.id)
		end
	end
	if #exact == 1 then
		return exact[1], nil
	elseif #exact == 0 and #starts == 1 then
		return starts[1], nil
	elseif #exact + #starts == 0 then
		return nil, "no player `" .. who .. "`"
	end
	return nil, "`" .. who .. "` matches several players: use #id"
end

local function find_session(query: string): Session?
	local id = tonumber((query:gsub("^#", "")))
	if id and sessions[id] then
		return sessions[id]
	end
	local low = query:lower()
	for _, s in sessions do
		local h = player(s.host)
		if h and h.name:lower() == low then
			return s
		end
	end
	return nil
end

local function leave_session(id: number, restore_world: boolean)
	local s = member_session[id]
	if not s then
		return
	end
	member_session[id] = nil
	s.members[id] = nil
	for i, mid in s.order do
		if mid == id then
			table.remove(s.order, i)
			break
		end
	end
	if restore_world then
		local p = player(id)
		if p and p.zone == s.zone then
			set_zone(id, 0)
		end
		if p then
			net.emit(id, "sixm:traffic", main_traffic)
		end
	end
	if #s.order == 0 then
		clear_session_timer(s)
		sessions[s.id] = nil
		return
	end
	if s.host == id then
		s.host = s.order[1]
		local h = player(s.host)
		local name = if h then h.name else ("#" .. s.host)
		tell_session(s, "session #" .. s.id .. ": " .. name .. " is now host")
	end
end

local function format_list(src: number)
	local ids = {}
	for id in sessions do
		table.insert(ids, id)
	end
	table.sort(ids)
	if #ids == 0 then
		sys(src, "no active sessions: /session create [coop|meet|cruise|pvp] [pin]")
		return
	end
	local parts = {}
	for _, id in ids do
		local s = sessions[id]
		local h = player(s.host)
		local hname = if h then h.name else ("#" .. s.host)
		local lock = if s.pin then "pin" else "open"
		table.insert(parts, "#" .. id .. " " .. s.preset .. " (" .. hname .. ", " .. member_count(s) .. "/" .. MAX_PLAYERS .. ", " .. lock .. ")")
	end
	sys(src, "sessions: " .. table.concat(parts, "; "))
	local mine = member_session[src]
	if mine then
		sys(src, "you are in session #" .. mine.id .. " (" .. mine.preset .. ", pvp " .. (if mine.pvp then "on" else "off") .. ", traffic " .. (if mine.traffic then "on" else "off") .. ")")
	end
end

local function valid_pin(pin: string?): boolean
	if not pin then
		return false
	end
	return #pin >= 1 and #pin <= 16 and pin:match("^[%w]+$") ~= nil
end

local function parse_toggle(v: string?): boolean?
	if not v then
		return nil
	end
	local low = v:lower()
	if low == "on" or low == "true" or low == "1" then
		return true
	elseif low == "off" or low == "false" or low == "0" then
		return false
	end
	return nil
end

local function session_command(src: number, args: { string })
	local sub = if args[1] then args[1]:lower() else "list"
	if sub == "list" or sub == "" then
		return format_list(src)
	end
	if src == 0 then
		return print("/session " .. sub .. " is for players")
	end
	local me = player(src)
	if not me then
		return
	end

	if sub == "create" then
		if me.zone == 1 then
			return sys(src, "story mode stays in zone 1: `story off` in F9 and restart for free roam")
		end
		local preset_key = if args[2] then args[2]:lower() else "coop"
		local preset = PRESETS[preset_key]
		if not preset then
			return sys(src, "unknown preset `" .. preset_key .. "`: use coop, meet, cruise or pvp")
		end
		local pin: string? = args[3]
		if pin and not valid_pin(pin) then
			return sys(src, "pin must be 1-16 letters or digits")
		end
		leave_session(src, false)
		local id = next_id
		next_id += 1
		local s: Session = {
			id = id,
			zone = SESSION_ZONE_BASE + id,
			preset = preset.name,
			host = src,
			pin = pin,
			pvp = preset.pvp,
			traffic = preset.traffic,
			spot = me.pos,
			members = { [src] = true },
			order = { src },
			invited = {},
			timer = nil,
		}
		sessions[id] = s
		member_session[src] = s
		set_zone(src, s.zone)
		net.emit(src, "sixm:traffic", s.traffic)
		local lock = if pin then " (pin " .. pin .. ")" else " (open)"
		sys(src, "created session #" .. id .. " [" .. s.preset .. "]" .. lock .. " in zone " .. s.zone)
		return
	end

	if sub == "join" then
		if me.zone == 1 then
			return sys(src, "story mode stays in zone 1: `story off` in F9 and restart for free roam")
		end
		local target = args[2]
		if not target then
			return sys(src, "/session join <id|host> [pin]")
		end
		local s = find_session(target)
		if not s then
			return sys(src, "no session `" .. target .. "`")
		end
		if member_session[src] == s then
			return sys(src, "you are already in session #" .. s.id)
		end
		if member_count(s) >= MAX_PLAYERS then
			return sys(src, "session #" .. s.id .. " is full (" .. MAX_PLAYERS .. "/" .. MAX_PLAYERS .. ")")
		end
		local pin = args[3]
		if s.pin ~= nil and pin ~= s.pin and not s.invited[src] and not is_admin(src) then
			return sys(src, "session #" .. s.id .. " requires a pin or invite")
		end
		leave_session(src, false)
		s.members[src] = true
		table.insert(s.order, src)
		member_session[src] = s
		set_zone(src, s.zone)
		net.emit(src, "sixm:traffic", s.traffic)
		tell_session(s, me.name .. " joined session #" .. s.id .. " (" .. s.preset .. ", " .. member_count(s) .. "/" .. MAX_PLAYERS .. ")")
		return
	end

	local s = member_session[src]
	if not s then
		return sys(src, "you are not in a session: /session list or /session create")
	end

	if sub == "leave" then
		leave_session(src, true)
		sys(src, "returned to main world (zone 0)")
		return
	end

	if sub == "tp" then
		if not s.spot then
			return sys(src, "no spot set yet: host can run /session spot")
		end
		net.emit(src, "sessions:tp", s.spot.x, s.spot.y, s.spot.z)
		return
	end

	if s.host ~= src and not is_admin(src) then
		return sys(src, "only the session host or an admin can run /session " .. sub)
	end

	if sub == "invite" then
		if not args[2] then
			return sys(src, "/session invite <player>")
		end
		local target, problem = find_player(args[2])
		if not target then
			return sys(src, problem or "no such player")
		end
		s.invited[target] = true
		local tp = player(target)
		local tname = if tp then tp.name else ("#" .. target)
		sys(src, "invited " .. tname .. " to session #" .. s.id)
		sys(target, me.name .. " invited you to session #" .. s.id .. " (" .. s.preset .. "): /session join " .. s.id)
		return
	end

	if sub == "kick" then
		if not args[2] then
			return sys(src, "/session kick <player>")
		end
		local target, problem = find_player(args[2])
		if not target then
			return sys(src, problem or "no such player")
		end
		if target == src then
			return sys(src, "use /session leave instead")
		end
		if not s.members[target] then
			return sys(src, "that player is not in session #" .. s.id)
		end
		s.invited[target] = nil
		leave_session(target, true)
		sys(target, "removed from session #" .. s.id)
		local tp = player(target)
		tell_session(s, (if tp then tp.name else ("#" .. target)) .. " was removed from session #" .. s.id)
		return
	end

	if sub == "spot" then
		if not me.pos then
			return sys(src, "position not known yet: move in game first")
		end
		s.spot = { x = me.pos.x, y = me.pos.y, z = me.pos.z }
		tell_session(s, "session #" .. s.id .. " meetup spot updated: /session tp")
		return
	end

	if sub == "pvp" then
		local on = parse_toggle(args[2])
		if on == nil then
			return sys(src, "/session pvp on|off")
		end
		s.pvp = on
		tell_session(s, "session #" .. s.id .. " pvp " .. (if on then "on" else "off"))
		return
	end

	if sub == "traffic" then
		local on = parse_toggle(args[2])
		if on == nil then
			return sys(src, "/session traffic on|off")
		end
		s.traffic = on
		for _, id in s.order do
			if player(id) then
				net.emit(id, "sixm:traffic", on)
			end
		end
		tell_session(s, "session #" .. s.id .. " traffic " .. (if on then "on" else "off"))
		return
	end

	if sub == "count" then
		local n = tonumber(args[2]) or 3
		n = math.max(3, math.min(10, math.floor(n)))
		clear_session_timer(s)
		local function announce(msg: string)
			for _, id in s.order do
				if player(id) then
					net.emit(id, "sessions:notify", msg, 1200)
					sys(id, "session #" .. s.id .. ": " .. msg)
				end
			end
		end
		announce(tostring(n) .. "...")
		local left = n - 1
		local sid = s.id
		s.timer = set_interval(1000, function()
			local current = sessions[sid]
			if not current then
				return
			end
			if left <= 0 then
				clear_session_timer(current)
				announce("GO!")
			else
				announce(tostring(left) .. "...")
				left -= 1
			end
		end)
		return
	end

	sys(src, "unknown subcommand `" .. sub .. "`: list, create, join, leave, invite, kick, spot, tp, pvp, traffic, count")
end

register_command("session", session_command, {
	help = "special small sessions: /session [list|create|join|leave|invite|kick|spot|tp|pvp|traffic|count]",
	usage = "/session <list | create | join | leave | invite | kick | spot | tp | pvp | traffic | count>",
	details = {
		"list (or nothing): the sessions open now",
		"create [coop|meet|cruise|pvp] [pin]: start one for up to 6 players; pin: 1-16 letters or digits, none = open",
		"join <id or host> [pin]: a session with a pin needs it, or an invite",
		"leave: back to free roam; tp: go to the session's meetup spot",
		"invite <name or #id>, kick <name or #id>: let a player in without the pin, or remove one",
		"spot: the meetup spot becomes where you stand; pvp on|off, traffic on|off: for the whole session",
		"count [3-10]: a countdown for everyone in the session, 3 seconds if no number",
	},
	complete = { { "list", "create", "join", "leave", "invite", "kick", "spot", "tp", "pvp", "traffic", "count" } },
})

on("impact", function(from: number, hit: any)
	local s = member_session[from]
	if s and not s.pvp then
		return false
	end
	if type(hit) == "table" and type(hit.target) == "table" and type(hit.target.player) == "number" then
		local ts = member_session[hit.target.player]
		if ts and not ts.pvp then
			return false
		end
	end
	return true
end)

on("player_left", function(p: any)
	if type(p) == "table" and type(p.id) == "number" then
		leave_session(p.id, false)
	end
end)

-- If a member leaves their session zone directly (e.g. `/zone 0`) or drops,
-- clean them up so stale slots never block the 6-player limit.
set_interval(2000, function()
	local drop = {}
	for id, s in member_session do
		local p = player(id)
		if not p or p.zone ~= s.zone then
			table.insert(drop, { id = id, restore = p ~= nil })
		end
	end
	for _, item in drop do
		leave_session(item.id, false)
		if item.restore then
			net.emit(item.id, "sixm:traffic", main_traffic)
		end
	end
end)

on("resource_stopping", function()
	for _, s in sessions do
		clear_session_timer(s)
		for _, id in s.order do
			local p = player(id)
			if p and p.zone == s.zone then
				set_zone(id, 0)
			end
			if p then
				net.emit(id, "sixm:traffic", main_traffic)
			end
		end
	end
	table.clear(sessions)
	table.clear(member_session)
end)
