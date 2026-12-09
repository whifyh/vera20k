# Battlefield Assist

Click **Battlefield Assist** at the upper left of the battlefield. In a live
match, **Alt+Shift+R** also opens or closes it unless you assigned that chord to
another command. The **Player Intelligence** panel lists active players with
their colour, starting team when known, credits, spare power, resource
gatherers and production. The cards group in-progress and queued builds by
type and show as many entries as fit. Scroll over a card to see more players.

- **Enemy markers** start enabled for every active opposing house. Open the
  player filters with the arrow and use the switch beside a player's name
  to hide or show that house's markers. The main switch preserves those
  choices when you turn markers off. A marker follows the house's units
  even under disguise, cloak or submerge. Fog hides markers outside the
  player’s visible cells.
- **Remove shroud** starts enabled in single-player campaigns and skirmishes.
  The panel switch or **Alt+Shift+B** in a live
  match toggles it. It shows the map and live bodies through the
  local shroud and fog, using the existing rendering and visibility rules for
  cloak and disguise. Turning it off restores the current exploration and fog.
  Radar still requires normal availability. Targeting continues to use the
  match's actual visibility.
- **Psychic Detection** starts enabled in single-player campaigns and skirmishes.
  It shows active enemy movement and attack orders through Yuri's native
  psychic detection lines, even
  without a Psychic Sensor or outside its range. The lines use each enemy's
  house colour and follow the normal shroud drawing rules. The switch is
  independent of player markers.

- **Force Orders** starts off. It enables normal movement, attack, deployment,
  passenger and building commands on objects of any player. Orders use the
  object's actual ownership for transport compatibility, capture and sale
  proceeds. While it is on, a shrouded object can be clicked as well as
  box-selected, and a selected unit stays selected as it moves through shroud.
  Normal attacks and Ctrl-click force fire can target units or buildings
  under shroud. Ctrl-click also orders force fire on a shrouded ground cell.
  The type-select key keeps its stock meaning: **T** gathers only your own
  objects of the selected type, on screen first and then across the map.
- **Borrow Units (L/K)** starts off. Select units and press **L** to take
  ownership, or select buildings and press **K**. The selection as a whole
  picks the direction: a mixed selection borrows only the objects not on loan
  yet and keeps the earlier loans with your house, while pressing the key with
  every selected object on loan returns them all. Shroud is no barrier:
  shrouded objects can be clicked, and borrowed, like any other. Active
  mind-control links must end before either side of the link can be borrowed
  or returned.
  The teal arrows on an object indicate a loan. If your house has borrowed
  any objects, the panel shows the total and **Return All**. Returns also
  work with the loan hotkeys switched off. A loan never keeps its original
  house in the match: once that house holds nothing else it is eliminated
  as usual. Your house takes permanent ownership of its loans, and the
  loan arrows and borrowed count clear for those objects.

- **Player Protection** starts enabled with **Retreat** in new single-player
  campaigns and skirmishes. Loading a save uses its protection settings.
  Protection reacts to attacks targeting
  your units or buildings, including hostile capture, infiltration and
  sabotage orders. **Retreat**, **Poison**, and **Weaken** can combine with
  either **Berserk** or **Neutral**. Checking one of those two clears the
  other. Older saves with both selected keep Neutral. For ordinary attacks,
  only **Retreat** intercepts the triggering attack. Clearing
  the final checkbox turns the master switch off. Select an effect before
  turning the master switch on again.
  - **Superweapon Immunity** gives a unit or building a temporary Iron
    Curtain when enemy superweapon damage reaches it. Infantry survive the
    protection. It lasts through the striking phase of a lightning storm,
    and nuclear radiation renews it while it deals damage.
  - **Berserk** applies the Chaos Drone's berserk state for 60 game seconds.
  - **Retreat** sends the attacker near one of its house's surviving buildings.
    If it has no usable destination, it stops. With Berserk checked, the
    attacker goes berserk and keeps its retreat order.
  - **Neutral** moves the attacker to the neutral house for 60 game seconds.
    When selected without Retreat, it takes effect as an admitted attack
    begins. The unit counts as neutral for defeat checks. When the purple
    hourglass disappears, the unit returns to its original house if that
    house is still in play. Saving preserves the
    timer. With Retreat checked, it heads toward its original house's base.
    An attacker with an active mind-control link keeps that link and its
    current allegiance.
  - **Poison** lasts 240 game seconds and drains 70% of the attacker's
    maximum health at application over that time, rounded down to whole HP.
    Poisoned units pause passive healing, including elite self-healing and
    Tech Hospital or Machine Shop bonuses. Repair units and depots can still
    repair them.
    Poisoned units show a green drop. Infantry killed by poison use the
    radiation death animation.
  - **Weaken** reduces firepower, armor, movement speed, firing rate, weapon
    range, and sight by 10% for 60 game seconds. Weakened units show a blue
    down arrow.

  Poison and weakness can run together. Repeated attacks neither
  stack them nor restart their timers. Saving preserves both states. When
  loading an older save with indefinite poison, its 240-second timer starts
  at load.

  When a passenger fires from an open-topped transport with Retreat checked,
  the transport takes the response once that frame. With Retreat unchecked,
  Poison and Weaken affect both the transport and the firing passenger.

- **Air-Drop Units** groups infantry, vehicles and ships, and aircraft by the
  sides defined in the active rules. Civilians, animals, and units without an
  eligible side appear under Neutral. Use the arrows in the title bar if
  the rules define more factions than fit in one row. Use the wheel or drag
  the scrollbar to browse the ten-row list, sorted by tech level from lowest
  to highest. The owner starts as **You**. Use the owner selector to choose
  another active player or the map's **Neutral** house when present.
  Select a unit and left-click the battlefield or radar to drop it for the
  selected owner. The game looks for a nearby landing cell if needed. You
  can target shrouded cells. The picker stays open for switching units and
  restores your last unit when reopened. Right-drag the battlefield to pan
  while aiming. Click **Cancel drop** to stop targeting and keep browsing.
- **Air Strikes (J)** marks selected units or buildings for repeated air
  strikes. Use the **Strike type** dropdown to choose the aircraft or missile.
  MiGs are selected by default. Other choices come from the active rules and
  can include Harriers, Black Eagles, Ospreys and V3 rockets. Aircraft track the
  marked object. Missiles enter from outside the playable area and fly toward
  the target's position at launch. Air Strike Ospreys can attack land and naval targets.
  The target carries an amber marker. Press **J** again to clear a fully marked
  selection. Switching strike types preserves the marks. Clearing a mark,
  switching types or turning the feature off recalls active planes. Missiles
  already launched finish their flight.
- **Unlimited Superweapons** starts off. Turn it on to get the superweapons
  of every faction on your sidebar, ready to fire without the usual charge,
  power or building requirements. A weapon still uses its normal targeting
  and two-stage sequence, where applicable. Turning the switch off restores
  the usual availability and recharge rules.

These controls are available in single-player campaigns and skirmishes. Orders,
loans and returns take effect when the game's command queue executes them.
The display choices reset when a scenario is started or restored.

The rendered panel reuses its text atlas and instance buffers. It samples the
House and Factory data every 12 game frames while open. The marker pass reads
the frame's Display members, so a marked house's hidden units are marked too,
and shows up to 512 outlines and 128 separated names per view. Removing the
shroud reuses the renderer's neutral A plane.
