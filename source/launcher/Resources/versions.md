# 1.3.63.ribbit | 2026-12-28
Kerosene and VISE share one menu window, and My mods says which mods really ran.
- With both Kerosene and VISE on, F4 opens one window with two tabs, Kerosene and VISE. LB / RB or Ctrl+Tab switches between them, and F4 closes it. Insert does not open VISE's menu by itself while both are on.
- Both menus stay the mods' own, so what their updates add is there too. `LARP_UNIFIED_MOD_MENU=off` gives each its own keys back.
- After a session, My mods shows which mods started, which did not, and the reason their loader's log gives. It says so plainly when VISE started no scripts.
- Leonida Map Tracker and Kerosene Multiplayer are put where VISE loads them. Kerosene Multiplayer brings Kerosene with it.
- If a mod's own page says it needs another mod, that one is now installed with it. The mod's page says so first, and you can answer "Not needed". Separate programs are only offered. Turning off a mod that others need asks first and names them.
- Mod pages and My mods warn when an author says not to use two mods together, when a mod is too old for another, when most reports say it does not work, and when it is archived. A warning never stops you.
- Share codes also keep your install types and the VISE mode. You can add a code to a profile you have, see what is new in it, paste a whole message, or save it as a file. Codes with these extras need 1.3.63.
- When a mod changes between VISE's ViceHook and its own, its saves and settings go with it. If there are two of a file, the newer is used and the other is kept.
- The launcher no longer freezes while it prepares a large mod, and Stop works then.
- 6MP, Sawgrass, Brokestar and VI:MP never get your single-player mods, also when you start them by hand. A co-op launcher keeps them and loads its own mod too.
- Your player name goes only into the settings of multiplayer mods, and the file as it was before is kept.
- Opening a companion app while the game runs leaves the game's mod files alone. A mod that is off no longer offers Launch.
- Play from VISE Manager works from any folder, checks your saves first and says why when it cannot start. VISE Manager's settings are only added to, never made or replaced.
- Script mods such as VI Emotes start again where VISE's own setting had switched scripts off.
- With VI Emotes on, holding its wheel key no longer closes the wheel. VicePatch no longer skips the title screen.
- Seven small savings of processor time: about 0.3 ms a frame on a fast drive with frame generation and 0.6 to 0.8 ms without, on our test PC. `LARP_SMALL_WINS=0` turns them off.
- Game files has a new row that explains how to keep Windows Defender from removing Liveleek.
- Coming from 1.3.58 or later, your shaders are used again.

# 1.3.62.ribbit | 2026-12-26
VISE and Kerosene run smoothly together, and the Mods page dynamically classifies companion launchers, installers, and archive formats with an override dropdown.
- VISE and ViceHook mods (such as Kerosene) no longer double-load ViceHook.dll or stall DLSS Frame Generation: Liveleek defaults to VISE Bridge mode (single hook and DX12 overlay) with a Standalone ViceHook fallback toggle in My mods, plus a runtime duplicate-host guard (`LARP_ALLOW_DUPLICATE_VICEHOOK=1` to override).
- Mods are dynamically classified from recipes, release assets, and descriptions into runtime mods, VISE plugins/scripts/packages, ReShade proxies, VFS stream/texture packs, companion pre-launch/handoff apps (such as 6MP), external installers, or server-only entries.
- Every mod detail page now includes an "Install as" dropdown to override the detected install type (and re-apply layout on installed mods), plus native `.7z`, `.rar`, and `.tar.*` extraction via Windows' built-in tar.
- Companion apps stage cleanly outside the game's live folder and integrate directly with Play (handoff launchers like 6MP start with your profile prepared, or pre-launch helpers start before the game); external `.exe`/`.msi` installers download and SHA-256-verify before asking for one-click confirmation.
- Coming from 1.3.58 or later, your shaders are used again.

# 1.3.61.ribbit | 2026-12-26
Less waiting on the graphics card and processor, and background shader tuning uses idle processors when there is room.
- Shared textures that only compute shaders write are zeroed by a clear instead of a copy, saving about 0.4 to 0.5 ms of card time a frame with the same picture.
- The graphics driver's background shader threads now use spare processors while the card is the limit and processors are idle, so tuned shaders carry over to later starts without slowing the drive.
- Small draw-record writes, shared table binds, texture-level locks and view-record waits spend less time queued behind each other on the processor.
- Also fixes an opacity micromap bake bug that left the view-heap note stale on the command list.
- Coming from 1.3.58 or later, your shaders are used again.

# 1.3.60.1.ribbit | 2026-12-26
Better mod pages. The game itself runs exactly as in 1.3.60.
- Mod pages show the author's full description and screenshots. Select a screenshot to enlarge it.
- Mods have their own icons and banners in Discover.
- Pictures in the WebP format now show.
- A mod's page says when its developer has proved on PortWatch that the project is theirs. That is not a check of its files.
- If PortWatch's full list does not answer, the launcher uses its plain one.

# 1.3.60.ribbit | 2026-12-25
Faster in the city: about 13% more frames downtown on our test PC, and nowhere slower.
- The graphics card copied small blocks of data hundreds of times a frame before reading them, for no reason. That was our mistake, in every version since 1.3.27, and it is fixed.
- On our test PC downtown went from 27.0 to 30.6 fps, a wet street from 28.4 to 31.0 and a fast drive from 25.4 to 26.3. Elsewhere the gain is smaller. Frames made by frame generation are not counted.
- Decoding sound takes less work on processors with AVX2, and sounds exactly the same.

# 1.3.59.ribbit | 2026-12-25
A small update, mostly for the launcher and Setup.
- The launcher sent its whole page to its own window over and over. After a search for saves that included every save found, and it could take gigabytes in a few hours. It now sends only what changed.
- What is new opens once after an update. Updates shows whether you have the latest version, and what every version changed.
- Setup's text is no longer cut off when Windows' display scaling is above 100%.
- The game does a little less work: on silent reverb, on files it already holds in memory, and on ray-traced leaves and fences when many come up at once.

# 1.3.58.ribbit | 2026-12-24
Faster and steadier, with a benchmark mode and a new launcher layout.
- A fast drive went from 19.6 to 25.5 fps on our test PC, and its longest hitch from 1.26 to 0.13 seconds. Frames made by frame generation are not counted.
- The first start prepares the game's shaders again, which can take 10 to 20 minutes or more. Later starts are quick.
- The shadows of leaves are fixed, and so is a tear with frame generation as a car passed from behind.
- New launcher layout with a window that resizes, a search in Settings and a short tour.
- Benchmark mode flies a fixed route and suggests settings if it ran poorly.
- Saves from other builds can be found and copied, with a backup.
- After a crash the launcher says why as far as it can tell, and offers a small report. Nothing is sent by itself.
- Alt+F4 closes the game cleanly, and your player name is applied properly.

# 1.3.54.1.bunny | 2026-12-21
A hotfix for updating. The game runs as in 1.3.54.
- Updating from 1.3.43 or older works again. It stopped at a file those launchers did not know.
- New runtime files can no longer stop an update.

# 1.3.54.bunny | 2026-12-21
What mods draw shows with frame generation on.
- Menus and HUDs drawn through VISE show with frame generation, such as the emote wheel of More VI Emotes.
- Discover says where its mods are listed and where their files come from.
- ReShade no longer stops the Mods page with an error.
- Mod profiles are saved and read more safely.

# 1.3.52.bunny | 2026-12-21
The Mods page.
- Find, install, update and remove mods in the launcher.
- Mod profiles keep their own files and settings, and can be shared with a code.
- One switch turns all mods off without losing anything.
- A runtime for older processors is included.

# 1.3.43.bunny | 2026-12-19
A hardware wizard, and a lot of work on speed and stability.
- The hardware wizard looks at your PC and suggests settings.
- RTX 40 and 50 cards can use their own hardware for ray-traced leaves and fences.
- Fixes for graphics card hangs with ray tracing.
- Less processor work per frame, and steadier memory use.
- A new warm-up screen, and more detail in the F9 statistics.

# 1.3.32.wallaby | 2026-12-16
A small step in how memory is sent to the graphics card.
- Copies to the card skip ranges that are already done with.
- Includes the launcher and card memory work of 1.3.31.

# 1.3.29.wallaby | 2026-12-14
More careful use of card memory.
- New profiles only report which textures could be let go, instead of acting on it. Saved settings are kept.
- New switches under Settings, Advanced for sharing and moving card memory.

# 1.3.28.wallaby | 2026-12-13 | pre-release
A test version for lower card memory use.
- Small copies on the card are packed closely instead of taking 64 KB each.
- Copies that were not used for a while are let go when card memory is full.
- The log says once a minute what card memory is used for.

# 1.3.24.wallaby | 2026-12-13
Fewer hitches from textures.
- Texture detail is uploaded on a thread of its own and no longer holds up a frame.
- Setup became a separate installer that downloads the latest version itself.
- Apply update installs an update ZIP after checking it.

# 1.3.14.kangaroo | 2026-12-13
A small update after 1.3.12.
- Shorter hitches are recorded too.
- Copies of game memory on the card have heaps of their own, so that others can empty.
- Memory is given back a little before the card's budget is reached.

# 1.3.12.kangaroo | 2026-12-13
Hitches are recorded, and card memory runs out less suddenly.
- A log of long frames that shows where their time went.
- Optional texture pressure acts before card memory is over its budget.
- More card memory is kept free for Ray Reconstruction and frame generation on cards below 14 GB.

# 1.3.10.kangaroo | 2026-12-13
A new launcher window, and Ray Reconstruction to try.
- New launcher look, with controller support and hardware setup.
- Ray Reconstruction as an option.
- Smaller texture and buffer memory on cards up to 12 GB.
- Empty texture memory is given back when card memory is full.

# 1.2.98.koala | 2026-12-12
Runtime and launcher brought up to date.
- NVIDIA's Streamline can be tried as an option. It is off by default.
- Keeps the lower memory use of 1.2.95.

# 1.2.95.koala | 2026-12-12
For cards with less memory.
- A low-memory profile is chosen by itself on NVIDIA cards with 6 to 8 GB.
- Owners of an RTX 3060 12 GB can try it too.

# 1.2.85.koala | 2026-12-11
The first public version.
- The launcher and the runtime in one package, with updates from a ZIP that is checked first.
