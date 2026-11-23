# Battlefield Assist

Click **Battlefield Assist** at the upper left of the battlefield. In a live
match, **Alt+Shift+R** also opens or closes it unless you assigned that chord to
another command. The **Player Intelligence** panel lists active players with
their colour, starting team when known, credits, spare power, resource
gatherers and current production. Each row previews up to two active builds
and shows how many other builds are queued or in progress. Use the page buttons
or roll the mouse wheel over the panel when more players are listed.

- **Enemy markers** start enabled for every active opposing house. Use the
  checkbox beside a player's name to hide or show that house's markers. The
  master checkbox preserves those choices while disabling all markers.
- **Remove shroud** starts off. The panel checkbox or **Alt+Shift+B** in a live
  match toggles it. It shows the map and live bodies through the
  local shroud and fog, using the existing rendering and visibility rules for
  cloak and disguise. Turning it off restores the current exploration and fog.
  Radar still requires normal availability. Targeting continues to use the
  match's actual visibility.
- **Psychic Detection** starts off. Turn it on to see active enemy movement
  and attack orders through Yuri's native psychic detection lines, even
  without a Psychic Sensor or outside its range. The lines use each enemy's
  house colour and follow the normal shroud drawing rules. The switch is
  independent of player markers.

The panel and switches are available during matches regardless of mode. The
display choices reset when a scenario is started or restored. They stay in the
client presentation and add no rules, network records or simulation state.

The rendered panel reuses its text atlas and instance buffers. It samples the
House and Factory data every 12 game frames while open. The marker pass reads
already-culled draw records and shows up to 512 outlines and 128 separated names
per view. Removing the shroud reuses the renderer's neutral A plane.
