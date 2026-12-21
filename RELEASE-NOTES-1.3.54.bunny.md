# Liveleek 1.3.54.bunny

Windows x64. This update makes what mods draw visible with frame generation on, and fixes the Mods page of 1.3.52.

## Mods in the game

- **HUD and menus drawn through VISE show with frame generation on**, such as the emote wheel of More VI Emotes. VISE turns its drawing off when it finds a frame generator, because others stop working when a mod draws over them. Liveleek's DLSS frame generation keeps working, so Liveleek sets `frame_gen_compat = off` in the profile's `vise.ini` when the game starts. A `safe` or `off` you wrote there yourself is left alone, and with the Streamline backend VISE keeps its own choice.
- Mods that draw this way are pointed at the queue the picture is shown from, which avoids flicker.

## Mods page

- **Discover** says where its mods are indexed from (PortWatch), when the list was last read and where the files come from. Each mod's window names its own source.
- Finding ReShade or its effects no longer stops the Mods page with an error until the launcher is restarted.
- A profile no longer disappears for a moment while it is being saved, and a profile that cannot be read no longer costs its mods their files.
- Mods that load as `hid.dll`, `d3d11.dll`, `d3d12.dll`, `dsound.dll`, `wininet.dll` or an older xinput go where the runtime loads them.
- A release with several builds in it installs the one for this launcher.
- A settings file made before the mod shipped one of its own is kept.

## Installation

Use FULL for a new installation. For an existing copy, close the game and launcher and apply UPDATE through **Updates** or the standalone UPDATER. Verify the matching SHA-256 file. Setup can also update an existing folder. Saved settings carry forward.

## Verification and limitations

The emote wheel was seen in the game with DLSS frame generation at 4x on an RTX 50 series card. A test on the same card generates at 4x while both functions such mods replace are replaced. FSR, Streamline and other cards were not tried with a mod drawing. Other mods' compatibility has not been verified, and the Mods page depends on PortWatch being reachable.
