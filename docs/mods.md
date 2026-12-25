# Using Mods in Liveleek

Open **Mods** in the launcher. The global switch controls whether mods load when you start the game. It starts on in a fresh profile, with no mod profile selected.

## Find and install

1. Open **Discover** and search or filter the PortWatch catalog. Use **Show untested** to include entries without the usual compatibility reports.
2. Open a mod card to see its description, screenshots, versions, dependencies and compatibility reports. Select **Install** to add it to the active profile. The launcher can create the first profile for you.
3. Use **My mods** to enable individual mods, update them, remove them or repair missing files. **Update all** appears when updates are available.

## Profiles

Create separate profiles for different sets of mods. The profile menu lets you rename, duplicate, delete or open a profile's folder. **Share code** copies the selected versions and enabled states. **Use a code** shows the contents before creating a profile. Profile settings stay local.

Close the game before switching profiles or changing the global Mods switch. A profile's files are prepared at launch. If something fails to load, check the message in **My mods** and the profile's `load-report.json` when available.

Only install mods you trust. Compatibility reports come from players and do not guarantee that a particular combination will work.

## Where the mods come from

The list, with its descriptions, pictures, likes and compatibility reports, is indexed from [PortWatch](https://portwatch-vi.xyz/mods/). Launchers are left out, and Liveleek adds ReShade and its standard effects. Files are downloaded straight from each mod's own project page, and ReShade from reshade.me. Liveleek does not make, host or review them.

**Owner verified** on a mod's page means its developer proved on PortWatch that the project is theirs. It does not mean anyone checked the files.

## Mods that draw over the game

VISE turns its drawing off where it finds a frame generator. Liveleek's own frame generation keeps working, so it sets `frame_gen_compat = off` in the profile's `vise.ini` when the game starts. Write `safe` there yourself if you would rather have no mod drawing.
