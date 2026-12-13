-- Snippit on Hyprland / Omarchy.
-- Installed to ~/.config/hypr/snipv.lua and loaded from hyprland.lua.

-- The editor sizes itself to hug the picture, so it floats instead of tiling.
o.window({ class = "^local\\.snipv\\.ui$" }, { float = true, center = true })

-- Two-finger moving and zooming of the picture at full strength. Omarchy turns
-- touchpad scrolling down to 40 % everywhere; Snippit was tuned for 100 %, so
-- without this the picture needs miles of finger travel to move.
o.window({ class = "^local\\.snipv\\.ui$" }, { scroll_touchpad = 1.0 })

-- The recording bar: a small pill at the bottom of the screen, on every
-- workspace, that never takes the keyboard from the app being recorded.
o.window({ class = "^local\\.snipv\\.ui$", title = "^Snippit Recording$" }, {
  float = true,
  pin = true,
  no_initial_focus = true,
  border_size = 0,
  no_shadow = true,
  move = { "(monitor_w-window_w)/2", "monitor_h-window_h-24" },
})

-- Snippit draws its own title bar; without this, a second one sits on top
-- whenever Hyprland's title-bar plugin is on. Applied once the session is up
-- and on every reload, since the plugin has to be loaded for the rule to exist.
local function own_title_bar()
  if hl.plugin and hl.plugin.hyprbars then
    hl.window_rule({ match = { class = "^local\\.snipv\\.ui$" }, ["hyprbars:no_bar"] = true })
  end
end
own_title_bar()
hl.on("hyprland.start", own_title_bar)

-- Super+Shift+S: snip (was Omarchy's Google Maps shortcut).
o.rebind("SUPER + SHIFT + S", "Snippit: take a snip", "snipv --capture")
-- Super+Shift+R: start recording; the same keys stop and save.
o.bind("SUPER + SHIFT + R", "Snippit: record screen / stop", "snipv --capture-video")

-- Keep Snippit loaded so a snip opens instantly.
hl.on("hyprland.start", function()
  hl.exec_cmd("snipv --background")
end)
