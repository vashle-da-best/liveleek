using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Text;
using System.Text.RegularExpressions;
using System.Xml;

#if BUNNY1354
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.54.1.bunny")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.54.1")]
#elif BUNNY1344
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.44.bunny")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.44.0")]
#elif BUNNY1343
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.43.bunny")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.43.0")]
#elif WALLABY1328
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.42.bunny")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.42.0")]
#elif WALLABY1327
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.33.wallaby")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.33.0")]
#elif WALLABY1326
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.32.wallaby")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.32.0")]
#elif WALLABY1325
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.31.wallaby")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.31.0")]
#elif WALLABY1324
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.30.wallaby")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.30.0")]
#elif WALLABY1323
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.23.wallaby")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.23.0")]
#elif WALLABY1322
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.22.wallaby")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.22.0")]
#elif WALLABY1321
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.21.wallaby")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.21.0")]
#elif WALLABY1320
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.20.wallaby")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.20.0")]
#elif WALLABY1319
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.19.wallaby")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.19.0")]
#elif KANGAROO1318
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.18.kangaroo")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.18.0")]
#elif KANGAROO1317
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.17.kangaroo")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.17.0")]
#elif KANGAROO1316
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.16.kangaroo")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.16.0")]
#elif KANGAROO1314
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.14.kangaroo")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.14.0")]
#elif KANGAROO137
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.7.kangaroo")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.7.0")]
#elif KANGAROO134
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.4.kangaroo")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.4.0")]
#elif KANGAROO131
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.1.kangaroo")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.1.0")]
#elif KOALA97
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.97.koala")]
#elif KOALA96
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.96.koala")]
#elif KOALA95
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.95.koala")]
#elif KOALA94
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.94.koala")]
#elif KOALA93
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.93.koala")]
#elif KOALA92
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.92.koala")]
#elif KOALA91
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.91.koala")]
#elif KOALA90
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.90.koala")]
#elif KOALA89
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.89.koala")]
#elif KOALA88
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.88.koala")]
#elif KOALA87
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.87.koala")]
#elif KOALA86
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.86.koala")]
#elif KOALA85
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.85.koala")]
#elif KOALA84
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.84.koala")]
#elif KOALA83
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.83.koala")]
#elif KOALA82
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.82.koala")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.82.0")]
#elif KOALA81
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.81.koala")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.81.0")]
#elif KOALA80
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.80.koala")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.80.0")]
#elif KOALA79
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.79.koala")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.79.0")]
#elif KOALA78
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.78.koala")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.78.0")]
#elif KOALA77
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.77.koala")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.77.0")]
#elif KOALA76
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.76.koala")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.76.0")]
#elif KOALA75
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.75.koala")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.75.0")]
#elif KOALA74
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.74.koala")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.74.0")]
#elif KOALA73
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.73.koala")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.73.0")]
#elif TANUKI72
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.72.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.72.0")]
#elif TANUKI71
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.71.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.71.0")]
#elif TANUKI70
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.70.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.70.0")]
#elif TANUKI69
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.69.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.69.0")]
#elif TANUKI68
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.68.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.68.0")]
#elif TANUKI67
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.67.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.67.0")]
#elif TANUKI66
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.66.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.66.0")]
#elif TANUKI65
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.65.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.65.0")]
#elif TANUKI64
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.64.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.64.0")]
#elif TANUKI63
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.63.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.63.0")]
#elif TANUKI62
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.62.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.62.0")]
#elif TANUKI61
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.61.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.61.0")]
#elif TANUKI60
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.60.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.60.0")]
#elif TANUKI59
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.59.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.59.0")]
#elif TANUKI58
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.58.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.58.0")]
#elif TANUKI57
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.57.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.57.0")]
#elif TANUKI56
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.56.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.56.0")]
#elif TANUKI55
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.55.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.55.0")]
#elif TANUKI54
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.54.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.54.0")]
#elif TANUKI53
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.53.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.53.0")]
#elif TANUKI52
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.52.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.52.0")]
#elif TANUKI51
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.51.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.51.0")]
#elif TANUKI50
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.50.tanuki")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.50.0")]
#elif RACCOON49
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.49.raccoon")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.49.0")]
#elif RACCOON48
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.48.raccoon")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.48.0")]
#elif RACCOON47
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.47.raccoon")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.47.0")]
#elif RACCOON46
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.46.raccoon")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.46.0")]
#elif RACCOON45
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.45.raccoon")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.45.0")]
#elif RACCOON44
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.44.raccoon")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.44.0")]
#elif RACCOON43
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.43.raccoon")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.43.0")]
#elif RACCOON42
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.42.raccoon")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.42.0")]
#elif RACCOON
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.41.raccoon")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.41.0")]
#elif PANDA_34
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.34.panda")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.34.0")]
#elif PANDA_33
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.33.panda")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.33.0")]
#elif PANDA_FULL_32
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.32.panda")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.32.0")]
#elif PANDA_32
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.3.32.panda")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.3.32")]
#elif PANDA_NEXT
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.31.panda")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.31.0")]
#elif PANDA
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.3.panda")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.3.0")]
#elif PENGUIN
[assembly: System.Reflection.AssemblyInformationalVersion("1.2.2.penguin")]
[assembly: System.Reflection.AssemblyFileVersion("1.2.2.0")]
#endif

namespace Liveleek {
    internal static class BuildIdentity {
#if BUNNY1354
        internal const string Version="1.3.54.1.bunny";
#elif BUNNY1344
        internal const string Version="1.3.44.bunny";
#elif BUNNY1343
        internal const string Version="1.3.43.bunny";
#elif WALLABY1328
        internal const string Version="1.3.42.bunny";
#elif WALLABY1327
        internal const string Version="1.3.33.wallaby";
#elif WALLABY1326
        internal const string Version="1.3.32.wallaby";
#elif WALLABY1325
        internal const string Version="1.3.31.wallaby";
#elif WALLABY1324
        internal const string Version="1.3.30.wallaby";
#elif WALLABY1323
        internal const string Version="1.3.23.wallaby";
#elif WALLABY1322
        internal const string Version="1.3.22.wallaby";
#elif WALLABY1321
        internal const string Version="1.3.21.wallaby";
#elif WALLABY1320
        internal const string Version="1.3.20.wallaby";
#elif WALLABY1319
        internal const string Version="1.3.19.wallaby";
#elif KANGAROO1318
        internal const string Version="1.3.18.kangaroo";
#elif KANGAROO1317
        internal const string Version="1.3.17.kangaroo";
#elif KANGAROO1316
        internal const string Version="1.3.16.kangaroo";
#elif KANGAROO1314
        internal const string Version="1.3.14.kangaroo";
#elif KANGAROO137
        internal const string Version="1.3.7.kangaroo";
#elif KANGAROO134
        internal const string Version="1.3.4.kangaroo";
#elif KANGAROO131
        internal const string Version="1.3.1.kangaroo";
#elif KOALA97
        internal const string Version="1.2.97.koala";
#elif KOALA96
        internal const string Version="1.2.96.koala";
#elif KOALA95
        internal const string Version="1.2.95.koala";
#elif KOALA94
        internal const string Version="1.2.94.koala";
#elif KOALA93
        internal const string Version="1.2.93.koala";
#elif KOALA92
        internal const string Version="1.2.92.koala";
#elif KOALA91
        internal const string Version="1.2.91.koala";
#elif KOALA90
        internal const string Version="1.2.90.koala";
#elif KOALA89
        internal const string Version="1.2.89.koala";
#elif KOALA88
        internal const string Version="1.2.88.koala";
#elif KOALA87
        internal const string Version="1.2.87.koala";
#elif KOALA86
        internal const string Version="1.2.86.koala";
#elif KOALA85
        internal const string Version="1.2.85.koala";
#elif KOALA84
        internal const string Version="1.2.84.koala";
#elif KOALA83
        internal const string Version="1.2.83.koala";
#elif KOALA82
        internal const string Version="1.2.82.koala";
#elif KOALA81
        internal const string Version="1.2.81.koala";
#elif KOALA80
        internal const string Version="1.2.80.koala";
#elif KOALA79
        internal const string Version="1.2.79.koala";
#elif KOALA78
        internal const string Version="1.2.78.koala";
#elif KOALA77
        internal const string Version="1.2.77.koala";
#elif KOALA76
        internal const string Version="1.2.76.koala";
#elif KOALA75
        internal const string Version="1.2.75.koala";
#elif KOALA74
        internal const string Version="1.2.74.koala";
#elif KOALA73
        internal const string Version="1.2.73.koala";
#elif TANUKI72
        internal const string Version="1.2.72.tanuki";
#elif TANUKI71
        internal const string Version="1.2.71.tanuki";
#elif TANUKI70
        internal const string Version="1.2.70.tanuki";
#elif TANUKI69
        internal const string Version="1.2.69.tanuki";
#elif TANUKI68
        internal const string Version="1.2.68.tanuki";
#elif TANUKI67
        internal const string Version="1.2.67.tanuki";
#elif TANUKI66
        internal const string Version="1.2.66.tanuki";
#elif TANUKI65
        internal const string Version="1.2.65.tanuki";
#elif TANUKI64
        internal const string Version="1.2.64.tanuki";
#elif TANUKI63
        internal const string Version="1.2.63.tanuki";
#elif TANUKI62
        internal const string Version="1.2.62.tanuki";
#elif TANUKI61
        internal const string Version="1.2.61.tanuki";
#elif TANUKI60
        internal const string Version="1.2.60.tanuki";
#elif TANUKI59
        internal const string Version="1.2.59.tanuki";
#elif TANUKI58
        internal const string Version="1.2.58.tanuki";
#elif TANUKI57
        internal const string Version="1.2.57.tanuki";
#elif TANUKI56
        internal const string Version="1.2.56.tanuki";
#elif TANUKI55
        internal const string Version="1.2.55.tanuki";
#elif TANUKI54
        internal const string Version="1.2.54.tanuki";
#elif TANUKI53
        internal const string Version="1.2.53.tanuki";
#elif TANUKI52
        internal const string Version="1.2.52.tanuki";
#elif TANUKI51
        internal const string Version="1.2.51.tanuki";
#elif TANUKI50
        internal const string Version="1.2.50.tanuki";
#elif RACCOON49
        internal const string Version="1.2.49.raccoon";
#elif RACCOON48
        internal const string Version="1.2.48.raccoon";
#elif RACCOON47
        internal const string Version="1.2.47.raccoon";
#elif RACCOON46
        internal const string Version="1.2.46.raccoon";
#elif RACCOON45
        internal const string Version="1.2.45.raccoon";
#elif RACCOON44
        internal const string Version="1.2.44.raccoon";
#elif RACCOON43
        internal const string Version="1.2.43.raccoon";
#elif RACCOON42
        internal const string Version="1.2.42.raccoon";
#elif RACCOON
        internal const string Version="1.2.41.raccoon";
#elif PANDA_34
        internal const string Version="1.2.34.panda";
#elif PANDA_33
        internal const string Version="1.2.33.panda";
#elif PANDA_FULL_32
        internal const string Version="1.2.32.panda";
#elif PANDA_32
        internal const string Version="1.2.3.32.panda";
#elif PANDA_NEXT
        internal const string Version="1.2.31.panda";
#elif PANDA
        internal const string Version="1.2.3.panda";
#elif PENGUIN
        internal const string Version="1.2.2.penguin";
#else
        internal const string Version="Liveleek";
#endif
    }
    public sealed class Profile {
        public string Console { get; set; }
        public bool RayTracing { get; set; }
        public string Refresh { get; set; }
        public string Resolution { get; set; }
        public string TitleCap { get; set; }
        public string Upscaler { get; set; }
        public string Quality { get; set; }
        public string FrameGen { get; set; }
        /// Most frames a second shown, generated ones included ("Off": no limit): see Install.HostRate.
        public string MaxFps { get; set; }
        public string Generator { get; set; }
        public string Display { get; set; }
        public string Monitor { get; set; }
        public string Game { get; set; }
        public string Cache { get; set; }
        public string Pipelines { get; set; }
        public string Data { get; set; }
        public string Logs { get; set; }
        public string Temp { get; set; }
        public string Dlss { get; set; }
        public string Fsr { get; set; }
        public string Controls { get; set; }
        /// Look for a newer public release when Liveleek starts (AutoUpdate); a version the player
        /// skipped is not offered again at start.
        public bool CheckUpdates { get; set; }
        public string SkippedUpdate { get; set; }
        public string StreamBudget { get; set; }
        public string CardBudget { get; set; }
        public string Warmup { get; set; }
        public string MipEviction { get; set; }
        /// LARP_TEXTURE_PRESSURE (runtime 1.3.4.kangaroo): on, streamed textures are asked a level
        /// coarser while the card's memory use is over its Windows budget, and go back once clear.
        public bool TexturePressure { get; set; }
        /// LARP_DLSS_PRESET: the DLSS model preset (J..M are the current transformer models; the
        /// runtime's own default is M). Read at start.
        public string DlssPreset { get; set; }
        /// LARP_RAY_RECONSTRUCTION (runtime 1.3.7.kangaroo): DLSS Ray Reconstruction (nvngx_dlssd.dll)
        /// answers the upscaler in place of DLSS Super Resolution, fed from the title's G-buffer.
        /// Off by default; the runtime falls back to Super Resolution if NGX refuses it.
        public bool RayReconstruction { get; set; }
        /// Diagnostic mode (1.3.45): LARP_D3D12_DRED=1 (device-removed data names the command the
        /// card stopped at; Microsoft puts its breadcrumbs at 2-5% of a frame) and LARP_HITCH_LOG=1
        /// (every slow frame logged with what it waited on). Off by default; off leaves both to the
        /// Advanced switches.
        public bool DiagnosticMode { get; set; }
        /// Use more VRAM (1.3.51): LARP_VRAM_MARGIN_MB=small, a thirty-second of the budget kept
        /// free in place of 1,536 MB on cards under 14 GB. The runtime goes back to the usual
        /// margin the first time the use passes the budget. Off by default; off leaves the
        /// margin to the Advanced switch.
        public bool SmallVramMargin { get; set; }
        /// The Mods switch (1.3.52): off, the runtime loads no mods from anywhere (LARP_NO_MODS=1).
        public bool ModsEnabled { get; set; }
        /// The mod profile in use, a folder in mods\profiles (ModStore); empty for none, and then
        /// the runtime looks in its own mods folders as before.
        public string ModProfile { get; set; }
        public Dictionary<string,string> Advanced { get; set; }
        /// The newest set of [`Profile.AddedDefaults`] this profile has had added (0: none):
        /// `Settings.Read` adds a newer set's switches the profile does not name, once.
        public int DefaultsAdded { get; set; }

        /// Advanced switches on by default from launcher 1.2.69: in new profiles, and added
        /// once to an older profile that does not name them (a value it has is kept, and one
        /// removed after that stays removed).
        internal const int AddedDefaultsSet = 69;
        internal static readonly KeyValuePair<string,string>[] AddedDefaults = {
            new KeyValuePair<string,string>("LARP_DSTORAGE_ORDER","oldest"),
            new KeyValuePair<string,string>("LARP_INFLATE","fast"),
        };

        public Profile() {
            Console = "series-x"; RayTracing = true; Refresh = "165";
            Resolution = "Profile default"; TitleCap = "60"; Upscaler = "off";
            Quality = "performance"; FrameGen = "off"; Generator = "dlss"; MaxFps = "Off";
            Display = "borderless"; Monitor = "Primary";
            Game = ""; Cache = "cache"; Pipelines = ""; Data = "data"; Logs = "logs"; Temp = "temp";
            Dlss = "bin/dlss"; Fsr = "bin/fsr"; Controls = "controls.ini";
            CheckUpdates = true; SkippedUpdate = "";
            StreamBudget = "Profile default"; CardBudget = "Automatic";
            Warmup = "Selective"; MipEviction = "Least recently used";
            TexturePressure = true; DlssPreset = "M"; RayReconstruction = false;
            ModsEnabled = true; ModProfile = "";
            Advanced = new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase) {
                {"LARP_KEEP_USED","1"}, {"LARP_QUAD_NO_WAIT","1"},
                {"LARP_XMA_PRIORITY","2"}
            };
            foreach (var pair in AddedDefaults) Advanced[pair.Key] = pair.Value;
        }
    }

    internal sealed class Field {
        public string Group, Key, Label, Description, Values, Env;
        public string[] Choices { get { return (Values ?? "").Split(new[]{','}, StringSplitOptions.RemoveEmptyEntries); } }
    }

    internal sealed partial class Install {
        /// Pictures shown for each of the title's frames: frame generation's multiplier (FSR's
        /// generator makes one picture, so 2x at most), 1 without it or without an upscaler.
        internal static int Multiplier(Profile p) {
            if (p.Upscaler == "off" || String.IsNullOrEmpty(p.FrameGen) || p.FrameGen == "off") return 1;
            int m;
            if (!Int32.TryParse(p.FrameGen.TrimEnd('x','X'),out m) || m < 2) return 1;
            return p.Generator == "fsr" ? Math.Min(m,2) : m;
        }
        /// LARP_HOST_FRAME_RATE: LARP's frame clock paces the title's own frames, and frame
        /// generation multiplies what is shown on top of them. With a frame-rate limit the title is
        /// paced at the limit over the multiplier (165 fps with 4x: 41), never above the pacing
        /// target; without one, the pacing target as before ("Automatic": the title's own).
        internal static string HostRate(Profile p) {
            int pace = 0;
            bool paced = p.Refresh != "Automatic" && Int32.TryParse(p.Refresh,out pace);
            int max;
            if (String.IsNullOrEmpty(p.MaxFps) || p.MaxFps == "Off" || !Int32.TryParse(p.MaxFps,out max)) return paced ? pace.ToString() : "";
            int title = Math.Max(1,max / Multiplier(p));
            if (paced) title = Math.Min(title,pace);
            return title.ToString();
        }
    }

    internal sealed partial class Install {
        internal const string GameName = "game_scarlett_master.exe";
        internal static readonly UTF8Encoding Utf8 = new UTF8Encoding(false);
        internal readonly string Root;
        internal string Bin { get { return Path.Combine(Root,"bin"); } }
        internal string Runtime { get { return RuntimeFor(Bin,CpuRunsOptimized()); } }
        /// bin/larp-compat.exe: a runtime built for any x86-64 CPU, run where the CPU lacks what
        /// bin/larp.exe is built for (x86-64-v3, as every runtime since 1.3.37). Without that file,
        /// bin/larp.exe as always. Its process is named larp-compat.
        internal const string CompatRuntimeName="larp-compat.exe";
        internal static string RuntimeFor(string bin,bool optimized) {
            string compat=Path.Combine(bin,CompatRuntimeName);
            return !optimized && File.Exists(compat) ? compat : Path.Combine(bin,"larp.exe");
        }
        /// Where an update carries larp-compat.exe: the launchers up to 1.3.43 refuse a whole update
        /// with a file in bin/ they do not know, and take any file in assets/. From 1.3.54.1.
        internal const string CompatPayload="assets/runtime/larp-compat.exe";
        /// Puts the shipped larp-compat.exe in bin/, next to the libraries it loads, on a CPU that
        /// needs it and when bin/ has none or another version's. Whether it copied one.
        internal bool PlaceCompatRuntime() { return PlaceCompatRuntime(Root,CpuRunsOptimized()); }
        internal static bool PlaceCompatRuntime(string root,bool optimized) {
            if(optimized) return false;
            string from=Path.Combine(root,"assets","runtime",CompatRuntimeName), to=Path.Combine(root,"bin",CompatRuntimeName);
            if(!File.Exists(from) || (File.Exists(to) && SameFile(from,to))) return false;
            string part=to+"."+Guid.NewGuid().ToString("N")+".tmp";
            try { File.Copy(from,part); File.Move(part,to,true); }
            finally { if(File.Exists(part)) File.Delete(part); }
            return true;
        }
        static bool SameFile(string a,string b) {
            if(new FileInfo(a).Length!=new FileInfo(b).Length) return false;
            using(var x=File.OpenRead(a)) using(var y=File.OpenRead(b))
                return PackageUpdate.Hash(x)==PackageUpdate.Hash(y);
        }
        /// Whether this CPU (and Windows, for the AVX state) runs code built for x86-64-v3: AVX2,
        /// FMA, BMI1, BMI2, LZCNT and POPCNT by .NET's own checks (which include the OS saving the
        /// AVX state), and MOVBE and F16C by CPUID leaf 1 (ECX bits 22 and 29), which .NET does not check.
        internal static bool CpuRunsOptimized() {
            if(!(System.Runtime.Intrinsics.X86.Avx2.IsSupported && System.Runtime.Intrinsics.X86.Fma.IsSupported
                && System.Runtime.Intrinsics.X86.Bmi1.IsSupported && System.Runtime.Intrinsics.X86.Bmi2.IsSupported
                && System.Runtime.Intrinsics.X86.Lzcnt.IsSupported && System.Runtime.Intrinsics.X86.Popcnt.IsSupported))
                return false;
            if(!System.Runtime.Intrinsics.X86.X86Base.IsSupported) return false;
            int ecx=System.Runtime.Intrinsics.X86.X86Base.CpuId(1,0).Ecx;
            return (ecx & (1<<22))!=0 && (ecx & (1<<29))!=0;
        }
        /// The runtime's process names, either build.
        internal static readonly string[] RuntimeProcesses={"larp","larp-compat"};
        internal string Saved { get { return Path.Combine(Root,"liveleek.json"); } }
        internal string Shaders { get { return Path.Combine(Bin,"shader-replace"); } }
        internal readonly List<Field> GameFields = new List<Field>();
        internal readonly List<Field> EnvFields = new List<Field>();
        private static readonly HashSet<string> Assigned = new HashSet<string>(new[]{
            "LARP_GAME_DIR", "LARP_CACHE_DIR", "LARP_PIPELINE_CACHE_DIR", "LARP_DATA_DIR",
            "LARP_SHADER_REPLACE", "LARP_DLSS_PATH", "LARP_FSR_PATH", "LARP_SDL_PATH",
            "LARP_HOST_FRAME_RATE", "LARP_NO_RT", "LARP_RESOLUTION", "LARP_FRAME_RATE",
            "LARP_UPSCALER", "LARP_UPSCALER_SCALE", "LARP_FRAME_GENERATION", "LARP_FRAME_GENERATOR",
            "LARP_DISPLAY_MODE", "LARP_CONTROLS_INI", "LARP_WARM", "LARP_KEPT_ORDER",
            "LARP_TEXTURE_PRESSURE", "LARP_DLSS_PRESET", "LARP_RAY_RECONSTRUCTION",
            "LARP_MOD_PROFILE"
        }, StringComparer.OrdinalIgnoreCase);

        internal Install(string root) {
            Root = Path.GetFullPath(root);
            foreach (string line in Resource("Liveleek.Game").Split('\n')) {
                string[] parts = line.TrimEnd('\r').Split('\t');
                if (parts.Length != 6) continue;
                GameFields.Add(new Field { Group=parts[0], Key=parts[1], Label=parts[2], Description=parts[3], Values=parts[4], Env=parts[5] });
            }
            foreach (string line in Resource("Liveleek.Environment").Split('\n')) {
                string[] parts = line.TrimEnd('\r').Split('\t');
                if (parts.Length != 4) continue;
                EnvFields.Add(new Field { Group=parts[0], Key=parts[1], Label=parts[1], Values=parts[2], Description=parts[3] });
            }
        }

        internal static string Resource(string name) {
            using (Stream stream = Assembly.GetExecutingAssembly().GetManifestResourceStream(name))
            using (var reader = new StreamReader(stream, Utf8)) return reader.ReadToEnd();
        }
        internal bool Managed(string key) { return Assigned.Contains(key); }
        internal static string Discover(string start) {
            if (File.Exists(Path.Combine(start,"bin","larp.exe"))) return start;
            string sibling = Path.GetFullPath(Path.Combine(start, "..", "Larp"));
            return File.Exists(Path.Combine(sibling,"bin","larp.exe")) ? sibling : start;
        }
        internal Profile Read() {
            if (File.Exists(Saved)) {
                var p = new JsonCodec().Deserialize<Profile>(File.ReadAllText(Saved));
                if (p == null) throw new InvalidDataException("Liveleek settings are empty.");
                p.Advanced = new Dictionary<string,string>(p.Advanced ?? new Dictionary<string,string>(), StringComparer.OrdinalIgnoreCase);
                if (p.DefaultsAdded < Profile.AddedDefaultsSet) {
                    foreach (var pair in Profile.AddedDefaults)
                        if (!p.Advanced.ContainsKey(pair.Key)) p.Advanced[pair.Key] = pair.Value;
                    p.DefaultsAdded = Profile.AddedDefaultsSet;
                }
                return p;
            }
            var initial = new Profile();
            initial.DefaultsAdded = Profile.AddedDefaultsSet;
            string hint = Path.Combine(Root,"game-dir.txt");
            if (File.Exists(hint)) initial.Game = File.ReadAllText(hint).Trim();
            if (!File.Exists(Path.Combine(Root,"bin","dlss","nvngx_dlss.dll"))) { initial.Upscaler="off"; initial.FrameGen="off"; }
            if (Directory.Exists(Path.Combine(Root,"cache","pipelines-1056"))) initial.Pipelines = "cache/pipelines-1056";
            return initial;
        }
        internal void Save(Profile p) { Write(Saved,new JsonCodec().Serialize(p),Saved+".bak"); }
        internal bool HasBackup { get { return File.Exists(Saved+".bak"); } }
        internal Profile ReadBackup() {
            var p=new JsonCodec().Deserialize<Profile>(File.ReadAllText(Saved+".bak"));
            if(p==null) throw new InvalidDataException("The previous profile is empty.");
            p.Advanced=new Dictionary<string,string>(p.Advanced ?? new Dictionary<string,string>(),StringComparer.OrdinalIgnoreCase);
            return p;
        }
        internal static void Write(string file,string value,string backup=null) {
            Directory.CreateDirectory(Path.GetDirectoryName(file));
            string tmp = file + "." + Guid.NewGuid().ToString("N") + ".tmp";
            try {
                File.WriteAllText(tmp,value,Utf8);
                if (File.Exists(file)) File.Replace(tmp,file,backup);
                else File.Move(tmp,file);
            } finally { if (File.Exists(tmp)) File.Delete(tmp); }
        }
        internal string Full(string setting) {
            string value = Environment.ExpandEnvironmentVariables((setting ?? "").Trim());
            return value.Length == 0 ? "" : Path.GetFullPath(Path.IsPathRooted(value) ? value : Path.Combine(Root,value));
        }
        internal string Relative(string path) {
            string basis = Root.TrimEnd('\\','/') + Path.DirectorySeparatorChar;
            return path.StartsWith(basis,StringComparison.OrdinalIgnoreCase) ? path.Substring(basis.Length) : path;
        }
        internal string GameExe(Profile p) {
            string path = Full(p.Game);
            return path.Length == 0 ? "" : Path.GetFileName(path).Equals(GameName,StringComparison.OrdinalIgnoreCase) ? path : Path.Combine(path,GameName);
        }
        internal string Cache(Profile p) { return Full(String.IsNullOrWhiteSpace(p.Cache) ? "cache" : p.Cache); }
        internal string Pipelines(Profile p) { return String.IsNullOrWhiteSpace(p.Pipelines) ? Path.Combine(Cache(p),"pipelines") : Full(p.Pipelines); }
        internal string Data(Profile p) { return Full(String.IsNullOrWhiteSpace(p.Data) ? "data" : p.Data); }
        internal string Logs(Profile p) { return Full(String.IsNullOrWhiteSpace(p.Logs) ? "logs" : p.Logs); }
        internal string Temp(Profile p) { return Full(String.IsNullOrWhiteSpace(p.Temp) ? "temp" : p.Temp); }
        internal string ControlFile(Profile p) { return Full(String.IsNullOrWhiteSpace(p.Controls) ? "controls.ini" : p.Controls); }
        internal string SettingsFile(Profile p) {
            string exe = GameExe(p);
            string id = "00000000";
            if (exe.Length != 0) {
                string manifest = Path.Combine(Path.GetDirectoryName(exe),"MicrosoftGame.config");
                if (File.Exists(manifest)) {
                    var xml = new XmlDocument { XmlResolver = null };
                    using (XmlReader reader = XmlReader.Create(manifest,new XmlReaderSettings { DtdProcessing = DtdProcessing.Prohibit, XmlResolver = null })) xml.Load(reader);
                    XmlNode node = xml.SelectSingleNode("/Game/TitleId");
                    uint parsed;
                    if (node != null && UInt32.TryParse(node.InnerText.Trim(),System.Globalization.NumberStyles.HexNumber,null,out parsed)) id = parsed.ToString("X8");
                }
            }
            return Path.Combine(Data(p),id,"settings.ini");
        }
        internal string Output(Profile p) { return p.Resolution == "Profile default" ? (p.Console == "series-s" ? "1920x1080" : "2560x1440") : p.Resolution; }
        /// "Profile default": 2500 for Series S (cards under 10 GiB); Automatic for Series X, so the runtime keeps the
        /// title's own streaming budgets (a fixed 3000 cut them to 48% and left faces and the phone unloaded in busy places).
        internal string Stream(Profile p) { return p.StreamBudget == "Profile default" ? (p.Console == "series-s" ? "2500" : "Automatic") : p.StreamBudget; }
        internal string Check(Profile p) {
            if (!File.Exists(Runtime)) return "LARP runtime missing. Add bin\\larp.exe to this folder.";
            string exe = GameExe(p);
            if (exe.Length == 0 || !File.Exists(exe)) return "Choose your game folder in Files.";
            if (!Directory.Exists(Shaders) || !Directory.EnumerateFiles(Shaders,"*.dxil").Any()) return "Replacement shaders missing from bin\\shader-replace.";
            if (p.Upscaler == "dlss" && !File.Exists(Path.Combine(Full(p.Dlss),"nvngx_dlss.dll"))) return "DLSS selected. Choose its DLL folder in Files or use another upscaler.";
            if (p.FrameGen != "off" && p.Generator == "dlss" && !File.Exists(Path.Combine(Full(p.Dlss),"nvngx_dlssg.dll"))) return "DLSS frame generation selected. Choose its DLL folder in Files.";
            if (p.Console != "series-x" && p.Console != "series-s") return "Choose a Series X or Series S profile.";
            int hz;
            if (p.Refresh != "Automatic" && (!Int32.TryParse(p.Refresh,out hz) || hz < 24 || hz > 500)) return "Pacing target must be 24â€“500 Hz or Automatic.";
            int fps;
            if (!String.IsNullOrEmpty(p.MaxFps) && p.MaxFps != "Off" && (!Int32.TryParse(p.MaxFps,out fps) || fps < 24 || fps > 1000)) return "Frame-rate limit must be 24â€“1000 fps or Off.";
            if (!Regex.IsMatch(Output(p) ?? "", @"^\d{3,5}x\d{3,5}$")) return "Enter a valid output resolution.";
            foreach (string budget in new[]{Stream(p),p.CardBudget}) {
                int mb;
                if (budget != "Automatic" && (!Int32.TryParse(budget,out mb) || mb < 256 || mb > 65536)) return "Memory budgets must be 256â€“65,536 MiB or Automatic.";
            }
            string cache = Cache(p).TrimEnd('\\','/');
            string pipes = Pipelines(p).TrimEnd('\\','/');
            string data = Data(p).TrimEnd('\\','/');
            if (Inside(data,cache) || Inside(data,pipes) || Inside(cache,data) || Inside(pipes,data)) return "Keep save data separate from cache folders.";
            return null;
        }
        static bool Inside(string item,string root) {
            return item.Equals(root,StringComparison.OrdinalIgnoreCase) || item.StartsWith(root+"\\",StringComparison.OrdinalIgnoreCase);
        }
        internal ProcessStartInfo StartInfo(Profile p) {
            string failure = Check(p);
            if (failure != null) throw new InvalidOperationException(failure);
            foreach (string d in new[]{Cache(p),Pipelines(p),Data(p),Logs(p),Temp(p)}) Directory.CreateDirectory(d);
            var args = new List<string>{"run",GameExe(p),"--execute","--console",p.Console};
            if (Stream(p) != "Automatic") { args.Add("--stream-budget"); args.Add(Stream(p)); }
            if (p.CardBudget != "Automatic") { args.Add("--card-budget"); args.Add(p.CardBudget); }
            var start = new ProcessStartInfo(Runtime,String.Join(" ",args.Select(Quote))) {
                WorkingDirectory=Root, UseShellExecute=false, CreateNoWindow=true,
                RedirectStandardOutput=true, RedirectStandardError=true
            };
            foreach (var pair in p.Advanced) {
                if (Regex.IsMatch(pair.Key, @"^LARP_[A-Z0-9_]+$") && !Managed(pair.Key))
                    Set(start,pair.Key,pair.Value);
            }
            Set(start,"LARP_GAME_DIR",Path.GetDirectoryName(GameExe(p)));
            Set(start,"LARP_CACHE_DIR",Cache(p)); Set(start,"LARP_PIPELINE_CACHE_DIR",Pipelines(p)); Set(start,"LARP_DATA_DIR",Data(p));
            Set(start,"LARP_SHADER_REPLACE",Shaders); Set(start,"LARP_DLSS_PATH",Full(p.Dlss)); Set(start,"LARP_FSR_PATH",Full(p.Fsr)); Set(start,"LARP_SDL_PATH",Bin);
            Set(start,"LARP_HOST_FRAME_RATE",HostRate(p));
            Set(start,"LARP_NO_RT",p.RayTracing ? "0" : "1"); Set(start,"LARP_RESOLUTION",Output(p));
            Set(start,"LARP_FRAME_RATE",p.TitleCap=="Title default" ? "" : p.TitleCap);
            Set(start,"LARP_UPSCALER",p.Upscaler); Set(start,"LARP_UPSCALER_SCALE",Scale(p.Quality));
            Set(start,"LARP_FRAME_GENERATION",p.FrameGen); Set(start,"LARP_FRAME_GENERATOR",p.Generator); Set(start,"LARP_DISPLAY_MODE",p.Display);
            Set(start,"LARP_CONTROLS_INI",ControlFile(p));
            Set(start,"LARP_WARM",p.Warmup=="Full warmup" ? "0" : p.Warmup=="Report only" ? "report" : "used");
            Set(start,"LARP_KEPT_ORDER",p.MipEviction switch {
                "Title-guided" => "1",
                "Title-guided + report" => "1+report",
                "Least recently used" => "0",
                _ => "report"
            });
            Set(start,"LARP_TEXTURE_PRESSURE",p.TexturePressure ? "on" : "off");
            Set(start,"LARP_DLSS_PRESET",String.IsNullOrWhiteSpace(p.DlssPreset) ? "M" : p.DlssPreset.Trim());
            Set(start,"LARP_RAY_RECONSTRUCTION",p.RayReconstruction ? "1" : "0");
            if (p.DiagnosticMode) { Set(start,"LARP_D3D12_DRED","1"); Set(start,"LARP_HITCH_LOG","1"); }
            if (p.SmallVramMargin) Set(start,"LARP_VRAM_MARGIN_MB","small");
            string mods = new ModStore(Root).LiveFor(p.ModProfile);
            Set(start,"LARP_MOD_PROFILE",p.ModsEnabled ? mods : null);
            if (!p.ModsEnabled) Set(start,"LARP_NO_MODS","1"); else if (mods != null) Set(start,"LARP_NO_MODS",null);
            if (!start.EnvironmentVariables.ContainsKey("LARP_LOG") || String.IsNullOrWhiteSpace(start.EnvironmentVariables["LARP_LOG"])) Set(start,"LARP_LOG","info");
            Set(start,"TEMP",Temp(p)); Set(start,"TMP",Temp(p));
            return start;
        }
        internal static string Scale(string quality) {
            switch(quality) {
                case "native": return "1.0";
                case "ultra quality": return "0.77";
                case "quality": return "0.6666667";
                case "balanced": return "0.58";
                case "ultra performance": return "0.3333333";
                default: return "0.5";
            }
        }
        static void Set(ProcessStartInfo info,string key,string value) {
            if (String.IsNullOrEmpty(value)) info.EnvironmentVariables.Remove(key);
            else info.EnvironmentVariables[key] = value;
        }
        internal static string Quote(string s) {
            if (s.Length != 0 && !s.Any(c => Char.IsWhiteSpace(c) || c=='"')) return s;
            var text = new StringBuilder("\""); int slashes = 0;
            foreach (char c in s) {
                if (c=='\\') { slashes++; continue; }
                text.Append('\\', c=='"' ? slashes*2+1 : slashes).Append(c);
                slashes=0;
            }
            return text.Append('\\',slashes*2).Append('"').ToString();
        }
        private static readonly Lazy<Dictionary<string,string>> SettingAliases =
            new Lazy<Dictionary<string,string>>(() => {
                var aliases = new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
                foreach (string line in Resource("Liveleek.Game").Split('\n')) {
                    string[] parts = line.TrimEnd('\r').Split('\t');
                    if (parts.Length == 3 && parts[0] == "alias") aliases.Add(parts[1],parts[2]);
                }
                return aliases;
            });
        static string CurrentSettingKey(string key) {
            string current;
            return SettingAliases.Value.TryGetValue(key,out current) ? current : key;
        }
        internal static Dictionary<string,string> ReadIni(string file) {
            var values = new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
            if (File.Exists(file)) foreach (string line in File.ReadLines(file)) {
                string key,value;
                if (Entry(line,out key,out value)) values[CurrentSettingKey(key)]=value;
            }
            return values;
        }
        static bool Entry(string line,out string key,out string value) {
            key="";value="";
            string s = line.Trim();
            if (s.Length == 0 || ";#[".Contains(s[0].ToString())) return false;
            int pos=s.IndexOf('=');
            if(pos<1) return false;
            key=s.Substring(0,pos).Trim();value=s.Substring(pos+1).Split(';','#')[0].Trim();return true;
        }
        internal static void UpdateIni(string file, IDictionary<Field,string> changed) {
            var lines = File.Exists(file) ? File.ReadAllLines(file).ToList() : new List<string>();
            foreach (var pair in changed) {
                string update = pair.Key.Key + " = " + pair.Value;
                int found=lines.FindLastIndex(line => {
                    string key,value;
                    return Entry(line,out key,out value) &&
                        CurrentSettingKey(key).Equals(pair.Key.Key,StringComparison.OrdinalIgnoreCase);
                });
                if(found>=0) { lines[found]=update; continue; }
                string section="["+pair.Key.Group+"]";
                int start=lines.FindIndex(line => line.Trim().Equals(section,StringComparison.OrdinalIgnoreCase));
                if(start<0) { lines.Add(""); lines.Add(section); lines.Add(update); continue; }
                int next=lines.FindIndex(start+1,line => line.TrimStart().StartsWith("[",StringComparison.Ordinal));
                lines.Insert(next<0 ? lines.Count : next,update);
            }
            if (changed.Count>0) Write(file,String.Join(Environment.NewLine,lines)+Environment.NewLine);
        }
    }
}

