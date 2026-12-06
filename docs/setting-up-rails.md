# Setting up grind rails

This guide shows how the Coconut Mall port gets grind rails a kart can land on, ride and jump off in Mario Kart World 1.8.0, and how to set them up on another custom course. It follows on from [Porting a Mario Kart Wii course to Mario Kart World](porting-wii-courses.md) and starts with the course actor, its collision and the race file already built. The rail code is in [`rails.rs`](../tools/prop-actor/src/rails.rs), and [`convert.rs`](../tools/prop-actor/src/convert.rs) and [`phive_writer.rs`](../tools/prop-actor/src/phive_writer.rs) add the rails' collision.

Liam's last playtest showed every rail drawn where it should be, but the kart bounced off every rail instead of grinding. The collision fix below and the changes that depend on it pass the tests but haven't been ridden in game yet, and each section that relies on them says so.

## What a grind rail is

A grind rail is three parts that have to line up:

- **The path.** A `RailSlidePath` graph rail in the race file's `Rails` array. A kart that lands on the path grinds along it. It draws nothing and needs no actor, link or `PathAdditionalData` entry.
- **The top.** An upward road face flush with the path, which is what the kart lands on. The path has no collision of its own.
- **The model.** Something drawn along the path, so a player can see where the rail runs.

Each rail is a map with `Gyaml` set to `Work/Gyml/GraphRailDefGParam/RailSlidePath.gear__GraphRailDefGParam.gyml`, `Name` `RailSlidePath`, a `Hash`, an `InstanceId`, `IsClosed` false and its `Points`. Each point is a `RailSlidePath.Node` with `Parent` set to the rail's hash, `Translation` in world metres, `Rotate`, `RectOffset` and `RectSize`. Curved rails also give each point Bezier handles in `Control0` and `Control1`. `Rotate` holds Euler angles read as `Rz * Ry * Rx` that turn the point's +Z along the rail. `graph_rails` in `rails.rs` writes all of this.

### What shipped rails do

A scan of the shipped `RailSlidePath` rails of five stages (`ToadFactory`, `Coaster`, `AirshipFortress`, `WestCity` and `MooMooFarm`) found these patterns. The scan reads the world tile files (`Banc/<tile>.bcett.byml.zs`) as well as the race files.

- Nearly every point on a pipe rail, and every point on the Coaster's spiral, lies within a few millimetres of an upward road face (208 of Toad's Factory's 212 pipe points). That face is type `0x04` (road) with sub-material `0x0d`, the metal surface of the pipes.
- Pipe rails use `RectOffset` `[0.0, 0.5]` and `RectSize` `[0.5, 1.0]` on nearly every point (206 of Toad's Factory's 212). Race-file rails and many stage rails use `[0.0, 0.0]` and `[0.5, 0.5]`.
- Race-file rails have at most 11 points. Rails in the tile files run longer, up to 78 points on one Coaster rail and 55 on one in Airship Fortress.
- Rails almost never share an end with another rail.

## Find the rails in the course model

Pick every rail out of the Wii model by its material and texture rows, never by triangle index, so one rule covers the whole course and carries over to another one. `rails::all` gathers every kind with the `--escalator-rails` and `--wii-rails` flags.

| Kind | Where it runs | What draws it |
|---|---|---|
| `Escalator` | the `line_m` balustrade ridges 150 to 800 Wii units above the tread, checked at three points up each belt (KMP `GOBJ` `0x025e` and `0x0260`), along the middle of each ridge's flat top | the Wii balustrade |
| `Handrail` | the top edge of each `fence_m` railing quad, the faces that sample rows 0 to 140 of `sh_fence` | 3D bars built from the Wii railings |
| `SpiralInner` | the top edge of each spiral ramp's inner wall. A spiral is a run of the enemy route that climbs or drops at least 1,000 units while turning at least 120 degrees one way | red pipe |
| `SpiralOuter` | the top edge of a spiral's outer wall past the halfpipe, from the wall's highest point to its end (`Spiral::tail`). Only the outdoor spiral has one. The rest of the outer wall is a halfpipe with no rail, described under [Halfpipes](porting-wii-courses.md#halfpipes) | red pipe |
| `Planter` | the rim of the grass planter at the foot of a spiral | red pipe |
| `Ledge` | the road-facing top edge of a `grass_m` top over a `kabe3_m` wall, with the route within 40 m of it and 0.5 to 6 m below | red pipe |
| `Fountain` | a closed ring along the middle of each fountain rim's flat top (KMP `GOBJ` 11) | red pipe |
| `Strip` | one straight line along each row of yellow parking-lot strips, the texels of the yellow divider bar in `sh_road_line` mapped back onto the `z_road_line_m` faces, as one rail for each half-sunk run between dives | red pipe, half-buried, diving under the road |
| `Curb` | the middle of the flat top of each `line_m` brick curb that drops 0.5 to 2 m to the floor, with the route within 40 m of its open side and 4 m of its height, and no other rail over it | the Wii curb |

Rails shorter than 5 m (`MIN_LENGTH`) are left out.

Watch for texture rows that wrap. A railing face whose top row is -1 reads as row 511 once the row is wrapped into the texture, so a test for rows 0 to 140 misses it. Shift all three corners' rows by the same multiple of the texture height first. Two of Coconut Mall's 23 railings, the curved one on the ground floor and the high balcony in the atrium, only show up with that shift.

## Write the path

`rails.rs` keeps rails in Wii units and maps them to world metres (x 0.012) with the course's `Place`, the same start-line anchor and turn as the course actor.

- Curved rails (the spiral walls and the planter rim) get a point about every 12 m (`CURVE_STEP`), with Bezier handles fitted to the Wii polyline between them. Fountain loops get one every 4 m.
- Railings, ledges and curbs ride round their corners as one rail. `rails::chamfered` cuts each plan corner of 30 degrees or more into turns of 45 degrees at most: one cut for a square corner, two or three for a sharper one. Each cut runs 3 m back and 3 m on along the rail (`CHAMFER_LEG`), or half the way to the next cut, whichever is less. An end leg shorter than 6 m goes whole, so a railing that turns into a wall still ends on the wall's face, and the cut starts as far back along the railing as the wall stands from it. A loop starts and ends halfway along its longest side, so all its corners take cuts. Points closer than 0.5 m merge first, which takes out the curbs' 0.22 m jogs. The railing's 3D top bar follows the cut, and the bars under it keep the square corner over the walls karts hit.
- Straight rails split into separate rails only where they bend more than 30 degrees and either the slope changes by that much, as where a parking-lot pipe dives under the road, or the plan turns more than 45 degrees. No gap is longer than 60 m (`MAX_GAP`).
- Each rail goes out as one graph rail, however many points it needs. Don't cap rails at 12 points because the race-file rails stop there; the tile-file rails above show that longer rails work.
- Every point gets the pipe-rail values `RectOffset` `[0.0, 0.5]` and `RectSize` `[0.5, 1.0]`.

The path sits where the kart rides, at the top of the thing it follows: the railing's top bar, the balustrade's top, or the top of the pipe. A pipe resting on a wall or ledge has its top 0.94 m (two radii) above the surface. A parking-lot pipe is half-buried, so its top is 0.47 m above the road. `Rail::ride_lift` gives the height for each kind, and the path, the collision top and the pipe model all read it.

## Give every rail a road top

This section is waiting on a playtest.

In the build Liam played, the pipes had no collision, and each path floated 0.94 to 1.33 m above the floor or wall top under it, so the kart met that surface and not the rail. His report on that build was "I keep bouncing on the red rail ... The bouncing behavior occurs on all rails across the track."

`rails::collision_tops` adds the face the shipped rails have. Along each rail it lays a strip of upward triangles 0.94 m wide (one pipe radius to either side) at the ride height, sampled every metre on curved rails and at each point on straight ones. The strip follows the same lifted Bezier the game reads from the race file, so the path and its top can't drift apart. The triangles get tag 8 (`RAIL_TOP_TAG`), and `phive_writer` adds a ninth material row for it, type `0x04` with sub-material `0x0d`, as on Toad's Factory's and the Coaster's pipes.

`every_course_rail_has_flush_road_collision_and_clear_headroom` in `convert.rs` builds Coconut Mall's collision and checks that every rail has this top flush with its path and no wall above it. `landing_faces_follow_the_written_path_for_every_rail_kind` in `rails.rs` checks the same for one rail of each kind.

**Boost.** Liam's report: "The boost panel radius should extend to hit the rail surface so players still get boosted." A kart grinding rides the rail top, so a boost floor under or beside the rail never touches it. `collision` lays the tops with `rails::rail_tops`, which tags a stretch of top with tag 9 (`RAIL_BOOST_TAG`) wherever one of the Wii's boost pads or ramps (KCL types 6 and 7, `boost_floors`) lies within 0.97 m of the ride path to either side (`BOOST_REACH`, the top's half-width and half a metre more) and no more than 4.5 m below it (`BOOST_DROP`). It cuts the top where the floor starts and stops along the rail. Tag 9's material row keeps the rail top's type `0x04` and sub-material `0x0d` and adds the dash flag from tag 3's row, the row the shipped `CmnObj_DashBoard000_A` collision uses, so the face is the same metal road with a boost. On Coconut Mall that covers grassy ledges 2 and 3, the pipes on the grass along both sides of the ramp with a boost pad at its foot and another at its top. Each boosts over 33 m, beside the two pads, which lie 0.47 m to the side and 3.3 to 3.8 m below the path. The railings 6 m over the boost ramp at the top floor's exit don't boost. Nor do the escalator balustrades: their belts are tag 3 to carry karts up and down, but they aren't boost pads. `boost_spans_cover_a_pad_under_or_beside_the_path` and `rail_tops_boost_over_and_beside_boost_floors_and_nowhere_else` check it. This is waiting on a playtest.

## Clear the way on and off

A kart has to reach the rail from the side or above, and get off it again.

- **Walls over the rail.** On Coconut Mall's spirals the Wii collision walls stand up to 8 m above the wall tops the rails follow, so a kart hit the wall before it reached the rail. `rails::open_rail_walls` cuts every wall face (tags 2 and 5) inside a box along the rail that is one pipe radius to either side and reaches from the rail up to 8 m (`RAIL_JUMP_RISE`) above it. The parts of the wall below the rail and beside the box stay. On a curved rail the boxes follow the curve every 0.5 m, so where a rail turns off its wall, as the outdoor spiral's snake does, no sliver of the wall is left beside it. `wall_opening_keeps_the_wall_below_a_sloping_rail` checks the cut on a sloping rail.
- **Ends over the floor.** A rail that stops in mid-air can't be reached from the floor under it. Liam's report on ExpFix66, about the outdoor spiral's inner rail, which ended 3.3 m over the plaza, was "Extend this rail to start from inside the ground so it is reachable from the ground." `rails::ground_ends` runs a pipe rail on from each low end whose path hangs 0.7 to 6 m (`GROUND_GAP`) over a drivable floor in the Wii collision (`course.kcl`). The 0.7 m is the height a hop lifts a kart (`HOP_REACH`, measured under "Curbs up to railings" below). The run goes straight on in plan until its path is 0.3 m (`GROUND_DEPTH`) under the floor, so a kart driving or hopping at road level lands on it. Over its first 6 m it steepens from the rail's own grade to 10 degrees (`GROUND_SLOPE`), the limit the railing ramps up to the spirals keep. The run becomes part of the rail's points, so the path, the road top, the pipe, the wall openings and the Lakitu clearance all follow it.

  An end gets no run when it's the rail's top end, when its pipe rests on the floor under it (its path no more than 0.1 m higher over the floor than the pipe's own height, `GROUND_REST`), as the shipped pipes rest on theirs, when another rail or the rest of its own rail comes within 2 m of it, when the floor under the run ends or steps by more than 0.5 m, when a solid wall stands across the run more than 2 m from the end, or when the run would be longer than 40 m. Nearer than 2 m, a wall across the run is the end of the wall the rail rides, and `open_rail_walls` cuts it above the run. The parking-lot strips and the spiral rails get no run. On Coconut Mall no other rail needs one. `rails::sloped_end` lays a single run, for any other rail that has to end in the floor. `sloped_ends_ease_down_into_the_floor_and_stop_at_walls` and `rails_run_down_into_the_floor_at_their_low_ends` check them.
- **Spiral feet.** Liam asked for the spiral rails to stop diving into the ground, and for each spiral's inner rail to start where a kart on the road can hop on. At the foot of a spiral the race climbs, `rails::snake` turns the inner rail off its wall where the wall's top crosses out over the planter at its foot. It follows the planter's ledge round on a circle 0.47 m (`SNAKE_OUT`) past its sloped skirt, easing down at 10 degrees, and stops where its path is 0.6 m over the road (`FOOT_HOP`), within a hop. On Coconut Mall that's the outdoor spiral, whose rail turns over 8 m (`SNAKE_TURN`) and runs 24 m round the planter, between it and the striped pillars. The snake stops short instead wherever a drawn face would come within the pipe's radius of it. At the top of a spiral the race drives down, `rails::turn_off` runs the inner rail on back from the wall's top to 0.6 m over the floor. That's the mall spiral, whose wall's top ends against a building, so the run leaves the wall's top up to two points short of its end and turns away by up to 45 degrees over 10 m (`TURN_ANGLE`, `TURN_LEN`), easing into a 10 degree descent, wherever that keeps every drawn face out of the pipe. At its foot the rail ends with its wall. There the mall spiral's inner wall turns up again under the COCONUT GARDEN arch, 4.4 m over the road, and the end gets a wrench (below). The `model` step drops the flower cutouts along both runs, as it does along the walls. `no_rail_dives_into_the_floor_under_the_arch`, `the_climbed_spiral_rail_snakes_round_the_planter_to_the_road`, `the_mall_spiral_rail_starts_a_hop_over_the_floor` and `spiral_rail_flowers_leave_course_while_other_flowers_stay` check them.
- **Curbs up to railings.** Beside the entrance stairs up from the lawn, a brick curb 1.08 m high runs along the road and on under each stair railing, whose low end is 3.24 m above the curb. Liam asked: "Allow users to grind on the yellow and white brick here on both sides. They can then 'jump' up on to the red rail. Otherwise, they will get dumped off to the left of the brick ledge." `Ledge` doesn't find this curb, because its top and its side are both `line_m`, not `grass_m` over `kabe3_m`. `rails::curbs` puts a `Curb` rail along the middle of every such curb top beside the route and leaves out the stretch under the railing. On Coconut Mall that gives five curb rails, two of them beside these stairs. Where a curb rail runs on under a railing's low end, `curb_lead` lifts it off the curb top on a cubic that ends exactly on the railing's low end at the railing's own grade, no steeper than 10 degrees, over 25.5 m beside these stairs. `join_railings` then makes the curb rail and the railing one rail, so the ride has no gap, bend or end at the join, and no wrench stands there. The only wrench is at the railing's top end. The model step draws the ramp as a silver metal riser in the railing posts' silver (`rails::curb_risers`, `push_curb_risers`), a 0.2 m tube that rises out of the curb top to the railing's end post. On ExpFix70 Liam said of the red pipe that stood there before: "This should not be red. It should be silver and connect cleanly with the next rail. You should also only have one single wrench at the end." `a_curb_rail_rises_onto_a_railing_as_one_rail` checks the rule.
- **Railing climbs and reach.** Where road runs along the floor more than a hop (`HOP_REACH`, 0.7 m) and no more than 6.5 m (`CLIMB_HEIGHT`) under a railing, `wall_climb` puts a flat climb face a pipe radius (0.47 m) in front of the bars, from the floor up to the lip onto the rail. `clear_inside_corners` drops climbs on the inside of corners, both where two ride lines meet and at bends of 15 degrees or more inside one line from `rails::chamfered`, so adjacent climb faces don't cross. `every_rail_can_be_reached_from_the_road` checks that every rail on the course is reachable by a charge jump (`CHARGE_REACH`, 1.5 m), a wall-ride climb face, or an end-to-end hop from another reachable rail. `every_rail_segment_lies_on_drawn_rail_geometry` checks that every `RailSlidePath` segment stays within 5 cm of drawn rail geometry (the pipe mesh, a 3D railing top bar, a curb ramp's metal riser, or a `line_m` balustrade or brick curb).
- **Invisible walls.** `collision` opens every invisible wall that comes within the rail's Lakitu clearance between 2 m below and 6 m above the rail (`RAIL_WALL_BELOW` and `RAIL_WALL_ABOVE`), and `no_invisible_wall_stands_by_a_rail` checks that none it keeps comes within 3 m of one. A kept invisible wall level with a rail stops karts getting on the wall top it runs along and blocks the way off it.

## Keep Lakitu away

A kart that misses a trick off a rail has to land on floor that isn't Rescue ground, or Lakitu picks it up. `rails::Clearance` covers the floor within 15 m (`RAIL_RESCUE_CLEARANCE`) of a rail in plan, from 8 m above the rail down, widening by 1 m for each metre of drop for the arc of a kart jumping off. `collision` cuts Rescue floors along its edge into pieces down to 600 Wii units and gives the pieces inside the tag of the floor they were.

The clearance keeps a floor as track only where it carries on from the rail. A kart that drives off it has to reach the route within 100 m round the lap (`RAIL_PROGRESS_GAP`) of where the rail runs, so a jump off a rail can't skip part of the lap. Inside the clearance, Lakitu still waits on grass more than 9.6 m from the route, on a floor a kart can't drive back from, and on a floor that joins the route further round the lap. Liam found both kinds on ExpFix66, in the channel under the mall spiral's outer wall and on the grass left of the boardwalk ledge rail. [Lakitu pickup ground](porting-wii-courses.md#lakitu-pickup-ground) and [Grind rails](porting-wii-courses.md#grind-rails) in the porting guide describe how the off-track floor becomes Rescue ground in the first place.

Give every new kind of rail a clearance. `every_rail_in_the_race_file_has_a_lakitu_clearance` fails if a rail reaches the race file without one. `coconut_mall_lakitu_never_waits_by_a_rail_along_the_route` checks the built collision wherever a rail runs within 9 m of the route, and `exit_dividers_have_handrails_and_lakitu_clearance` checks the two railings beside the jump ramp at the exit.

## Draw the rail

Where the Wii model already draws something a player reads as a rail, ride that. Draw a pipe only where nothing shows one.

- **Railings.** The Wii railings are flat cutout quads in `fence_m`, with no thickness. `convert.rs` replaces each of the 23 railing runs with round 3D bars and vertical silver posts in `sh_fence`'s colours, with the top of the top bar flush with the Wii railing's top edge, where the path runs.
- **Escalators.** These rails ride the top of the Wii balustrade and draw no pipe. Liam asked for the Toad's Factory pipes there to go, so karts grind on the stage geometry itself. `escalator_rails_have_no_pipe_and_ride_balustrade_tops` keeps every escalator path within 3 cm of the balustrade top. Liam confirmed grinding on the balustrades works.
- **Curbs.** These rails ride the top of the Wii brick curb and draw no pipe along the brick, except where a `curb_lead` ramp rises off the brick up to a stair railing, which rides a silver metal riser and runs on up the railing as one rail.
- **Centring on the balustrade.** Between the belts of a side-by-side pair, a wall stands right beside each balustrade, 2.1 m higher. A rail placed at the middle of everything that rises above the tread lands 0.65 m off the balustrade, toward that wall. `rails::escalators` cuts each ridge where its top steps up or down and keeps the lowest step, the one beside the belt. At every point up the belt it moves the rail to the middle of that flat top, measured to a quarter of a Wii unit. `escalator_rails_run_along_the_middle_of_the_balustrade_top` measures each top across the belt on its own and keeps every rail within 3 cm of its middle.
- **Pipes.** Every other rail gets Toad's Factory's red pipe: 0.47 m in radius (`PIPE_RADIUS`), ten-sided, in `CmnTex_Stage_ToadFactory_PipeRail_00` with its UV layout. All the pipes are one model on one more actor, `CmnObj_CMallRail000`, a copy of the shipped `CmnObj_SignBoardWarioStadium000` sign board with its collision taken out. The rail's road top is its collision.
- **Parking-lot strips.** These pipes sit half-buried with their centre on the road, and the yellow divider paint under them goes. `convert.rs` drops every `z_road_line_m` face whose UVs overlap any repeat of the divider bar in `sh_road_line`, with its dark lower border, and keeps the road arrows. On Coconut Mall that is 67 of the 84 faces. Liam asked for both after seeing the pipes perched on the paint. `strip_pipes_sink_into_the_road_with_flush_ride_and_collision` and `parking_divider_strips_leave_the_course_model` check them.
- **One straight pipe for each row.** The painted strips wobble by up to 4 degrees, and a pipe that followed each strip zigzagged and broke off with flat ends. `rails::strip_rows` joins strips into a row when they lie within 10 degrees of each other and of the line between their centres, with less than 4 m between them. It fits one least-squares line through the row and splits it only where it bends by more than 5 degrees. Coconut Mall has 21 rows, 177 m or 241 m long.
- **Dives under the road.** Each row's pipe sits half-buried from its first strip to its last, unbroken, and dives under the road only at both ends of the row. Gaps along a row made the ride choppy. At each end of a run the pipe bends down on a 3 m elbow, turning 32 degrees over 1.6 m, until its top is 5 cm under the road. A tighter bend would turn the pipe more steeply over a shorter distance. Each row is its own `RailSlidePath` with its own road top, and its path ends with the pipe under the road, so a kart rolls off where the row ends. `strip_rows_take_in_skewed_strips_and_split_where_they_bend`, `strip_pipes_stay_half_sunk_the_whole_row_and_dive_at_its_ends` and `parking_strip_rows_are_straight_and_half_sunk_end_to_end` check them.

## Fountain loops and wrenches

This section is waiting on a playtest.

Liam asked for a rail round each fountain that karts can ride round and round, with wrenches pointing the way the track goes so nobody gets stuck on it.

- **The loop.** `rails::fountain_loops` lays one closed `Fountain` rail round the rim of each fountain (KMP `GOBJ` 11). The rims aren't round. Each has four lobes, 10.6 m out from the centre between them and 14.7 m at their tips, and a flat top about 2 m wide that tilts 5 degrees outward. `fountain_rim` measures the rim on 360 bearings from the course model and puts the rail along the middle of the flat top, the run no steeper than 10 degrees (`RIM_FLAT`) around its crest. Both loops are 82 m round.
- **Closing it.** None of the 7,648 shipped `RailSlidePath` rails is closed, so a loop is a ring of points whose last point is its first, with `IsClosed` false. `runs` gives the two ends the same direction and handles, so the curve has no kink at the seam. It writes a loop's points every 4 m (`LOOP_STEP`) instead of every 12 m, so the curve follows the lobes.
- **Which way.** Each loop goes the way the route turns round its fountain (`route_sweep`). At fountain 1 the route passes within a metre of the centre and barely turns round it, so either way would do there.
- **The pipe.** The rim is a flat stone band, and nothing on it looks like a rail, so the loop gets the red pipe, as the planter rim does, with the usual road top, wall openings and Lakitu clearance.

### The wrench

The wrench is the shipped `CmnObj_RailSideOFF000_A_00`, "レールスライドはがし(直線)" (rail slide peeler, straight). DK Pass, the three Central battle courses and the InterStage files around DK Pass all place it the same way. Each wrench has a 2-point `RailSlidePath` of its own, 3 m long and climbing 25 degrees (one in DK Pass climbs 40), with `RectOffset` `[0.0, 0.0]` and `RectSize` `[0.5, 0.5]`. The actor stands 0.25 m along that rail from its first point and 0.25 m below it, turned by the first point's `Rotate`. The model runs 3 m along its own +Z from the hub to the jaw, so the shipped turn lays it along its rail. The nearest other slide rail is at least 15 m away, so the wrench is a kicker of its own that a kart grinds into, not a fitting on a longer rail. `wrench_rails` and `wrench_pose` copy this layout, and `place_wrenches` in `main.rs` adds the actors. Liam wants each wrench standing like a "Y" instead, jaw on top and handle down to the rail, so the actor gets its own turn (`upright_of`): +Z straight up, with the flat face towards the throw. The rail keeps the shipped turn.

Each fountain loop gets one wrench, where the loop points at the route 12 m past the rim (`LOOP_AIM`). The loop starts and ends at the wrench, so a kart that gets on anywhere meets it within one lap. One wrench is enough for that, and more would only cut the ride shorter. Both fountain wrenches point within 2 degrees of their loop and straight at the route ahead.

### Wrenches at dead ends

A kart that grinds to the end of a rail into a wall, or off a drop, needs turning back towards the route. `rails::end_wrench` checks every rail end:

- A dead end has a wall standing across the way on within 6 m (`END_LOOK`), no floor within 12 m below the way on (`END_DROP`), or only off-track floor there. `off_track` judges that by the route, as `offtrack::Track` does before any rail clears Lakitu from the ground, and counts the Rescue floors as off the track too. Walls running beside the rail don't count, as `open_rail_walls` cuts them above it.
- An end that runs into the floor, and a closed ring, is never a dead end.
- The low end of a spiral rail that hangs more than a hop (0.7 m) over the floor is always a dead end (`spiral_drop`), even with track straight on. The wall it rides ends there, and Liam asked for a wrench to put karts back on the course.
- The wrench starts 3 m back along the rail (`END_BACK`) and aims at the route point 6 to 60 m away (`END_AIM`) and up to 30 m down (`END_AIM_DROP`) that needs the least turn, between 20 and 135 degrees (`END_TURN`), with no wall in the way.
- Where no route point lines up, `end_sweep` tries every 5 degrees of turn up to 165 (`END_SWEEP_TURN`) and takes the least turn that lands, preferring one towards the nearest route point. Railing 8's balcony end only has one back along the balcony.
- Where nothing fits 3 m back, the wrench steps back a metre at a time, up to 12 m (`END_BACK_MAX`), to clear a corner wall or a strip of off-track ground beside the end.
- The upright wrench doesn't hang over the floor, so a low rail takes one too. The fountain rim curbs by the sandy plaza get one at each dead end.

On Coconut Mall 34 rail ends get one, besides the two fountain wrenches. Liam's two spiral spots both do. The foot of the mall spiral's inner rail under the arch gets one turning 20 degrees towards the route 57 m away, and the end of the outdoor spiral's edge rail gets one turning 22 degrees towards the route 28 m away. `rail_ends_get_wrenches_by_the_rule` prints the verdict for every end, and `every_dead_rail_end_has_an_upright_wrench` checks the rule: every dead end has an upright wrench unless it hands off to the road, to another rail within 2 m, or to Lakitu, where no throw from any spot lands on track.

`every_wrench_throw_lands_on_track` checks every metre from 4 to 20 m out along each wrench's heading. Each one has floor under it that isn't Lakitu ground, fountain water or off the track, with no wall in the way. `each_fountain_gets_one_closed_rail_on_its_rim`, `fountain_loops_go_the_way_the_route_passes`, `fountain_wrenches_point_where_the_route_goes_next`, `a_loop_is_written_smooth_through_its_seam` and `wrench_rails_copy_the_shipped_ones` check the rest.

The playtest has to show whether a kart grinding the loop or a rail catches the wrench's rail and is thrown off it, and how far the throw carries.

## What didn't work

- **A path with nothing under it.** The path alone doesn't hold a kart up. Without a road top flush with it, karts bounce off the rail.
- **A 12-point cap.** The race-file rails have at most 11 points, which looked like a limit. The tile-file rails run to 78 points, so there's no reason to split a rail into 12-point pieces.
- **A pipe on a rail that's already drawn.** On the escalators Liam asked to ride the balustrade itself, not a pipe on top of it.
- **A pipe resting on the road.** On the parking-lot strips a full pipe stood 0.94 m tall in the lane, over yellow paint that still showed.
- **Picking faces by triangle index.** Materials and texture rows keep working when the model changes and on other courses. A list of triangles doesn't.
- **A row test that ignores wrapping.** It missed two railings whose top rows sit just below 0.
- **Keeping only the longest piece of a wall edge.** `wall_top` keeps the longest chain of edges, and `spirals` keeps the longest stretch that never climbs, so a post, a gap in the wall or a small rise cuts the rest of the rail off.
- **The tallest wall top on an indoor spiral.** On the mall spiral the outer wall rises to the ceiling, so its top edge puts the rail against the ceiling, above the ramp.

## Not solved yet

- Whether karts see the pickups over the halfpipes as a cue to ride up the wall needs a playtest. If they don't, a plain coloured trim along the lip is the fallback.
- A concrete beam over the outdoor spiral blocks a kart riding the outer rail. It needs cutting out of both the model and the collision.

## Rails on another course

1. Build the course actor, collision and race file as the [porting guide](porting-wii-courses.md) shows.
2. Find each kind of rail by material and texture rows, and check that each one follows a surface a kart can see.
3. Write each rail as one `RailSlidePath` with the pipe-rail `RectOffset` and `RectSize`, with its path at the top of what it follows.
4. Lay a tag 8 road top along the same curve, tag 9 where it runs over or beside a boost floor, and cut walls out of the way above it.
5. Run each rail that ends in mid-air over a floor on down into it, and ramp each rail that runs on under a railing up to within a hop of the railing's low end.
6. Give every rail a Lakitu clearance, and open the invisible walls inside it.
7. Draw a pipe only where the model shows no rail, and remove paint or props it would sit on.
8. Run `cargo test --release --manifest-path tools/prop-actor/Cargo.toml --bin prop-actor`, then ride every rail in Lichii: land on it from above and from the side, ride it to the end, and jump off both sides.
