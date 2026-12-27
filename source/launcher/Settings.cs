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
[assembly: System.Reflection.AssemblyInformationalVersion("1.3.63.ribbit")]
[assembly: System.Reflection.AssemblyFileVersion("1.3.63")]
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
        internal const string Version="1.3.63.ribbit";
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
        /// Not used from 1.3.58, and "Off" in every profile from then on: this limit and `Refresh`
        /// (Host pacing) went to a variable the runtime never read. The limit that works is the
        /// entry Install.LimitKey of Advanced. Both stay in the file for older launchers.
        public string MaxFps { get; set; }
        public string Generator { get; set; }
        public string Display { get; set; }
        public string Monitor { get; set; }
        public string Game { get; set; }
        public string Cache { get; set; }
        public string Pipelines { get; set; }
        public string Data { get; set; }
        /// Liveleek's own data folder while `Data` is another build's, used in place (1.3.58, Saves
        /// from another build): where Copy puts saves then, and what "Go back" restores. Null
        /// otherwise, and emptied when the folder is changed on Game files. Set it after `Data`.
        /// Kept as entries of Advanced for the reason given at NameInMods: an older launcher that
        /// saved the profile would drop a property, and the other build's folder would then count
        /// as Liveleek's own, with copies going into it. The second entry says which folder it was
        /// said of: with another one in `Data`, chosen in such a launcher, it means nothing.
        internal const string DataBeforeKey="LIVELEEK_DATA_BEFORE_USE", DataInPlaceKey="LIVELEEK_DATA_IN_PLACE";
        [System.Text.Json.Serialization.JsonIgnore]
        public string DataBeforeUse {
            get {
                string before, place;
                return Advanced!=null && Advanced.TryGetValue(DataBeforeKey,out before) && !String.IsNullOrWhiteSpace(before)
                    && Advanced.TryGetValue(DataInPlaceKey,out place) && String.Equals(place,Data,StringComparison.OrdinalIgnoreCase) ? before : null;
            }
            set {
                if(String.IsNullOrWhiteSpace(value)) { Advanced.Remove(DataBeforeKey); Advanced.Remove(DataInPlaceKey); Advanced.Remove(DataNotYetKey); }
                else { Advanced[DataBeforeKey]=value; Advanced[DataInPlaceKey]=Data; }
            }
        }
        /// With DataBeforeUse: that folder was never made, because the game had not been started with
        /// Liveleek yet when the other one was chosen. So nothing is missing when it is not there.
        internal const string DataNotYetKey="LIVELEEK_DATA_NOT_YET";
        [System.Text.Json.Serialization.JsonIgnore]
        public bool DataNotYet {
            get { return DataBeforeUse!=null && Advanced.ContainsKey(DataNotYetKey); }
            set { if(value) Advanced[DataNotYetKey]="1"; else Advanced.Remove(DataNotYetKey); }
        }
        public string Logs { get; set; }
        public string Temp { get; set; }
        public string Dlss { get; set; }
        public string Fsr { get; set; }
        public string Controls { get; set; }
        /// Look for a newer public release when Liveleek starts (AutoUpdate); a version the player
        /// skipped is not offered again at start.
        public bool CheckUpdates { get; set; }
        public string SkippedUpdate { get; set; }
        /// Pre-releases are offered too (PreRelease.cs). Off unless switched on. "On" is kept as an
        /// entry of Advanced for the reason given at NameInMods; one that drops it has it off.
        internal const string PreReleasesKey="LIVELEEK_PRE_RELEASES";
        [System.Text.Json.Serialization.JsonIgnore]
        public bool PreReleases {
            get { string on; return Advanced!=null && Advanced.TryGetValue(PreReleasesKey,out on) && (on ?? "").Trim()=="1"; }
            set { if(value) Advanced[PreReleasesKey]="1"; else Advanced.Remove(PreReleasesKey); }
        }
        /// The pre-release that was skipped, kept the same way. SkippedUpdate holds a full release only.
        internal const string SkippedPreKey="LIVELEEK_SKIPPED_PRE_RELEASE";
        [System.Text.Json.Serialization.JsonIgnore]
        public string SkippedPre {
            get { string version; return Advanced!=null && Advanced.TryGetValue(SkippedPreKey,out version) ? version ?? "" : ""; }
            set { if(String.IsNullOrWhiteSpace(value)) Advanced.Remove(SkippedPreKey); else Advanced[SkippedPreKey]=value; }
        }
        public string StreamBudget { get; set; }
        public string CardBudget { get; set; }
        public string Warmup { get; set; }
        public string MipEviction { get; set; }
        /// LARP_TEXTURE_PRESSURE (runtime 1.3.4.kangaroo): on, streamed textures are asked a level
        /// coarser while the card's memory use is over its Windows budget, and go back once clear.
        public bool TexturePressure { get; set; }
        /// "Automatic" (1.3.58): neither on nor off is passed on, and the runtime goes by the card:
        /// on for NVIDIA cards with a budget under 16 GB, a lighter form for those up to 8 GB. Kept as an
        /// entry of Advanced for the reason given at NameInMods; an older launcher then has it on.
        internal const string TextureAutoKey = "LIVELEEK_TEXTURE_PRESSURE";
        [System.Text.Json.Serialization.JsonIgnore]
        public string TextureBrake {
            get { string auto; return !TexturePressure ? "Off" : Advanced != null && Advanced.TryGetValue(TextureAutoKey,out auto) && auto == "auto" ? "Automatic" : "On"; }
            set { TexturePressure = value != "Off"; if (value == "Automatic") Advanced[TextureAutoKey] = "auto"; else Advanced.Remove(TextureAutoKey); }
        }
        /// LARP_DLSS_PRESET: the DLSS model preset (J..M are the current transformer models), or
        /// Install.AutomaticPreset for the one NVIDIA names for the upscaling quality. Read at start.
        public string DlssPreset { get; set; }
        /// LARP_RAY_RECONSTRUCTION (runtime 1.3.7.kangaroo): DLSS Ray Reconstruction (nvngx_dlssd.dll)
        /// answers the upscaler in place of DLSS Super Resolution, fed from the title's G-buffer.
        /// Off by default; the runtime falls back to Super Resolution if NGX refuses it.
        public bool RayReconstruction { get; set; }
        /// Diagnostic mode (1.3.45): LARP_D3D12_DRED=1 (device-removed data names the command the
        /// card stopped at; Microsoft puts its breadcrumbs at 2-5% of a frame) and LARP_HITCH_LOG=1
        /// (slow frames logged with what they waited on). Off by default; off leaves both to the
        /// Advanced switches.
        public bool DiagnosticMode { get; set; }
        /// Use more VRAM (1.3.51): a smaller LARP_VRAM_MARGIN_MB, from 1.3.58 the one the card can
        /// stand (Install.VramMargin). Off by default; off leaves the margin to the Advanced switch.
        public bool SmallVramMargin { get; set; }
        /// The Mods switch (1.3.52): off, the runtime loads no mods from anywhere (LARP_NO_MODS=1).
        public bool ModsEnabled { get; set; }
        /// The player name of Settings is also given to the profile's multiplayer mods (1.3.58,
        /// ModNames). On unless switched off. "Off" is kept as an entry of Advanced that is no
        /// LARP_ variable: an older launcher passes only those to the game and keeps the others,
        /// where it would drop a property it does not know, and the switch would come back on.
        internal const string NameInModsKey="LIVELEEK_NAME_IN_MODS";
        [System.Text.Json.Serialization.JsonIgnore]
        public bool NameInMods {
            get { string off; return !(Advanced!=null && Advanced.TryGetValue(NameInModsKey,out off) && (off ?? "").Trim()=="0"); }
            set { if(value) Advanced.Remove(NameInModsKey); else Advanced[NameInModsKey]="0"; }
        }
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
        /// 1.3.55's set turns a saved LARP_DEFER_LISTS off, once: it was known to cause stutter. One set
        /// again after that stays.
        internal const int DeferListsOffSet = 155;
        /// 1.3.58's set takes out, once, what did nothing or did harm: variables without a reader in
        /// the runtime (a limit saved for one of them starts as Off, which is what it did), and the
        /// LARP_XMA_PRIORITY=2 every new profile got, which took the game's sound decoder out of
        /// Windows' class for sound threads. Another value of that one is somebody's own and stays.
        internal const int CleanedSet = 158;
        internal static readonly string[] Unread = { "LARP_KEEP_USED","LARP_QUAD_NO_WAIT","LARP_HOST_FRAME_RATE" };
        /// Brings an older profile up to date; `text` is the file it came from. Whether the last
        /// step, the cleaning, changed anything in it.
        internal bool Renew(string text) {
            if (DefaultsAdded < AddedDefaultsSet) {
                foreach (var pair in AddedDefaults)
                    if (!Advanced.ContainsKey(pair.Key)) Advanced[pair.Key] = pair.Value;
                DefaultsAdded = AddedDefaultsSet;
            }
            if (DefaultsAdded < DeferListsOffSet) {
                Advanced.Remove("LARP_DEFER_LISTS");
                DefaultsAdded = DeferListsOffSet;
            }
            if (DefaultsAdded >= CleanedSet) return false;
            DefaultsAdded = CleanedSet;
            // A profile from before the preset had a row was sent M, not the new Automatic.
            if (text.IndexOf("\"DlssPreset\"",StringComparison.Ordinal) < 0) DlssPreset = "M";
            bool changed = !(String.IsNullOrEmpty(MaxFps) || MaxFps == "Off");
            MaxFps = "Off";
            foreach (string key in Unread) changed |= Advanced.Remove(key);
            string sound;
            if (Advanced.TryGetValue("LARP_XMA_PRIORITY",out sound) && (sound ?? "").Trim() == "2") changed |= Advanced.Remove("LARP_XMA_PRIORITY");
            return changed;
        }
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
            TexturePressure = true; DlssPreset = Install.AutomaticPreset; RayReconstruction = false;
            ModsEnabled = true; ModProfile = "";
            Advanced = new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
            foreach (var pair in AddedDefaults) Advanced[pair.Key] = pair.Value;
        }
    }

    internal sealed class Field {
        public string Group, Key, Label, Description, Values, Env;
        public string[] Choices { get { return (Values ?? "").Split(new[]{','}, StringSplitOptions.RemoveEmptyEntries); } }
    }

    internal sealed partial class Install {
        /// Pictures shown for each of the title's frames: frame generation's multiplier (FSR and
        /// DittoSR make one picture, so 2x at most), 1 without it or without an upscaler.
        internal static int Multiplier(Profile p) {
            int m = FactorOf(p.FrameGen);
            if (p.Upscaler == "off") return 1;
            return p.Generator == "fsr" || p.Generator == "ditto" ? Math.Min(m,2) : m;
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
            "LARP_NO_RT", "LARP_RESOLUTION", "LARP_FRAME_RATE",
            "LARP_UPSCALER", "LARP_UPSCALER_SCALE", "LARP_FRAME_GENERATION", "LARP_FRAME_GENERATOR",
            "LARP_DISPLAY_MODE", "LARP_CONTROLS_INI", "LARP_WARM", "LARP_KEPT_ORDER",
            "LARP_TEXTURE_PRESSURE", "LARP_DLSS_PRESET", "LARP_RAY_RECONSTRUCTION",
            "LARP_MOD_PROFILE", ScreenKey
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
        /// The profile as it was before 1.3.58 cleaned it (Profile.Renew).
        internal string BeforeCleaning { get { return Saved+".before-1.3.58"; } }
        internal Profile Read() {
            using (Alone(false)) return ReadAlone();
        }
        Profile ReadAlone() {
            // A file that comes later is not from this window (Unchanged).
            known = "";
            if (File.Exists(Saved)) {
                // Not read, whatever it holds is not what this window goes by.
                string text = File.ReadAllText(Saved); known = text;
                var p = Parse(text,"Liveleek settings are empty.",out bool renewed);
                if (renewed) {
                    // Cleaned in the file too, with the file as it was kept beside it. Not written
                    // (a folder that is read only, or another window that has the turn), it is cleaned again
                    // at the next start.
                    if (turn != null) try {
                        if (!File.Exists(BeforeCleaning)) File.Copy(Saved,BeforeCleaning);
                        string cleaned = new JsonCodec().Serialize(p);
                        Write(Saved,cleaned); known = cleaned;
                    } catch (IOException) { } catch (UnauthorizedAccessException) { }
                }
                return p;
            }
            var initial = new Profile();
            initial.DefaultsAdded = Profile.CleanedSet;
            string hint = Path.Combine(Root,"game-dir.txt");
            if (File.Exists(hint)) initial.Game = File.ReadAllText(hint).Trim();
            if (!File.Exists(Path.Combine(Root,"bin","dlss","nvngx_dlss.dll"))) { initial.Upscaler="off"; initial.FrameGen="off"; }
            if (Directory.Exists(Path.Combine(Root,"cache","pipelines-1056"))) initial.Pipelines = "cache/pipelines-1056";
            return initial;
        }
        /// What liveleek.json held when this window last read or wrote it; null before that.
        string known;
        /// Set when the profile was read anew because of another window: the page shown is out of date.
        internal bool Reread;
        internal const string ChangedElsewhere = "Another Liveleek window or program has changed the settings. They were loaded again and nothing was saved. Make your change once more.";
        /// While it is held, no other launcher on this folder reads or writes the profile: comparing it
        /// and writing it are one step then. Windows ends the hold with the process, and removes the file,
        /// and one that was left by a power cut holds nothing. Nobody waits longer than a moment: reading
        /// goes on without it then, and `write` is refused, because the other one may be about to write.
        internal IDisposable Alone(bool write) {
            System.Threading.Monitor.Enter(turnGate);
            bool busy = false;
            if (turnDepth++ == 0) {
                var waited = Stopwatch.StartNew();
                while (true) {
                    try { turn = new FileStream(Saved+".lock",FileMode.OpenOrCreate,FileAccess.ReadWrite,FileShare.None,1,FileOptions.DeleteOnClose); busy = false; break; }
                    // Where no file can be made, the profile cannot be written either, and that says so.
                    catch (DirectoryNotFoundException) { break; } catch (UnauthorizedAccessException) { busy = false; } catch (IOException e) { busy = (e.HResult & 0xFFFF) == 32; }
                    if (waited.ElapsedMilliseconds >= TurnWait) break;
                    System.Threading.Thread.Sleep(5);
                }
            }
            var held = new Turn { Of=this };
            if (busy && write) { held.Dispose(); throw new InvalidOperationException(SavingElsewhere); }
            return held;
        }
        internal const int TurnWait = 1000;
        internal const string SavingElsewhere = "Another Liveleek window is saving the settings just now, so nothing was saved here. Try again. If it happens again, close the other window.";
        readonly object turnGate = new object();
        int turnDepth;
        FileStream turn;
        sealed class Turn : IDisposable {
            internal Install Of;
            public void Dispose() {
                var of = Of; Of = null;
                if (of == null) return;
                if (--of.turnDepth == 0 && of.turn != null) { of.turn.Dispose(); of.turn = null; }
                System.Threading.Monitor.Exit(of.turnGate);
            }
        }
        /// Two launchers on one folder must not undo each other's changes. Whatever else wrote the file
        /// is taken into `p`, and nothing is saved.
        internal void Unchanged(Profile p) {
            if (known == null || !File.Exists(Saved)) return;
            string text = File.ReadAllText(Saved);
            if (text == known) return;
            Profile theirs;
            // Damaged meanwhile: kept beside it, and this window's settings are the ones that are left.
            try { theirs = Parse(text,"",out _); } catch (Exception e) when (Damage(e)) { KeepUnread(); known = text; return; }
            foreach (var one in typeof(Profile).GetProperties())
                if (one.CanWrite && !Attribute.IsDefined(one,typeof(System.Text.Json.Serialization.JsonIgnoreAttribute))) one.SetValue(p,one.GetValue(theirs));
            known = text; Reread = true;
            throw new InvalidOperationException(ChangedElsewhere);
        }
        internal void Save(Profile p) {
            using (Alone(true)) {
                Unchanged(p);
                string text = new JsonCodec().Serialize(p);
                Write(Saved,text,Saved+".bak"); known = text;
            }
        }
        /// The file as it was before a change that failed; null: there was none.
        internal void PutBack(string text) { if (text == null) File.Delete(Saved); else Write(Saved,text); known = text; }
        /// One name can be there twice in different case after an edit by hand: the last one counts, as
        /// with a name that is there twice in the same case.
        static Profile Parse(string text,string empty,out bool renewed) {
            var p = new JsonCodec().Deserialize<Profile>(text);
            if (p == null) throw new InvalidDataException(empty);
            var entries = new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
            foreach (var one in p.Advanced ?? new Dictionary<string,string>()) entries[one.Key] = one.Value;
            p.Advanced = entries; renewed = p.Renew(text);
            return p;
        }
        static bool Damage(Exception e) { return e is System.Text.Json.JsonException || e is InvalidDataException || e is ArgumentException || e is InvalidOperationException; }
        /// Copies a profile that cannot be read under another name before anything is saved in its place.
        /// The name of the copy; null if there is none.
        internal string KeepUnread() {
            try {
                string text = File.ReadAllText(Saved);
                foreach (string old in Directory.GetFiles(Root,Path.GetFileName(Saved)+".unreadable-*")) if (File.ReadAllText(old) == text) return Path.GetFileName(old);
                string copy = Saved+".unreadable-"+DateTime.Now.ToString("yyyyMMdd-HHmmss",System.Globalization.CultureInfo.InvariantCulture), free = copy;
                for (int n = 2; File.Exists(free); n++) free = copy+"-"+n;
                File.Copy(Saved,free); return Path.GetFileName(free);
            } catch (IOException) { return null; } catch (UnauthorizedAccessException) { return null; }
        }
        /// The profile a start goes by, whatever state the file is in, and what to tell about it.
        internal Profile Load(out string notice) {
            notice = null;
            try { return Read(); }
            catch (Exception error) {
                string kept = Damage(error) ? KeepUnread() : null, said = kept == null ? "" : " The damaged file is kept as "+kept+".";
                if (HasBackup) {
                    try { var p = ReadBackup(); FromBackup = true; notice = (Damage(error) ? "Loaded the previous profile because the saved profile is damaged." : "Loaded the previous profile because the saved profile could not be read.")+said; return p; }
                    catch (Exception again) when (Damage(again) || again is IOException || again is UnauthorizedAccessException) { }
                }
                notice = "Could not load the saved profile. "+error.Message+said;
                return new Profile();
            }
        }
        /// Load had to take the backup.
        internal bool FromBackup;
        internal bool HasBackup { get { return File.Exists(Saved+".bak"); } }
        internal Profile ReadBackup() {
            return Parse(File.ReadAllText(Saved+".bak"),"The previous profile is empty.",out _);
        }
        internal static void Write(string file,string value,string backup=null) {
            Directory.CreateDirectory(Path.GetDirectoryName(file));
            string tmp = file + "." + Guid.NewGuid().ToString("N") + ".tmp";
            try {
                File.WriteAllText(tmp,value,Utf8);
                if (File.Exists(file)) File.Replace(tmp,file,backup);
                else File.Move(tmp,file);
            } catch (UnauthorizedAccessException e) {
                // Windows names the file written first, which nobody knows, and gives no advice.
                throw new UnauthorizedAccessException("Not saved: Windows does not let Liveleek write "+file+". In the Properties of the file and of its folder, take off Read-only and allow writing under Security, or move Liveleek to a folder of your own.",e);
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
        /// Most often it was there and an antivirus took it, right after an update (Liveleek is not signed).
        internal const string RuntimeGone="bin\\larp.exe is missing. Windows Defender may have removed it: see Windows Defender in Game files.";
        internal string Check(Profile p) {
            if (!File.Exists(Runtime)) return RuntimeGone;
            string exe = GameExe(p);
            if (exe.Length == 0 || !File.Exists(exe)) return "Choose your game folder in Game files.";
            if (!Directory.Exists(Shaders) || !Directory.EnumerateFiles(Shaders,"*.dxil").Any()) return "Replacement shaders missing from bin\\shader-replace.";
            if (p.Upscaler == "dlss" && !File.Exists(Path.Combine(Full(p.Dlss),"nvngx_dlss.dll"))) return "DLSS selected. Choose its DLL folder in Game files or use another upscaler.";
            if (p.FrameGen != "off" && p.Generator == "dlss" && !File.Exists(Path.Combine(Full(p.Dlss),"nvngx_dlssg.dll"))) return "DLSS frame generation selected. Choose its DLL folder in Game files.";
            if (p.Console != "series-x" && p.Console != "series-s") return "Choose a Series X or Series S profile.";
            if (!Regex.IsMatch(Output(p) ?? "", @"^\d{3,5}x\d{3,5}$")) return "Enter a valid output resolution.";
            foreach (string budget in new[]{Stream(p),p.CardBudget}) {
                int mb;
                if (budget != "Automatic" && (!Int32.TryParse(budget,out mb) || mb < 256 || mb > 65536)) return "Memory budgets must be 256 to 65,536 MiB or Automatic.";
            }
            string cache = Cache(p).TrimEnd('\\','/');
            string pipes = Pipelines(p).TrimEnd('\\','/');
            string data = Data(p).TrimEnd('\\','/');
            if (Inside(data,cache) || Inside(data,pipes) || Inside(cache,data) || Inside(pipes,data)) return "Keep save data separate from cache folders.";
            // A run of the benchmark itself is given its copy in there (BenchmarkRun.Changed).
            string run;
            if (AmongRuns(data) && !(p.Advanced.TryGetValue("LARP_BENCHMARK",out run) && Inside(data,run))) return InRuns;
            return null;
        }
        internal const string InRuns = "Choose another folder for saves and settings in Game files: the benchmark clears its own folder.";
        /// Whether a data folder lies where the benchmark puts its copies, and removes them again, or is
        /// the save it downloaded (this Liveleek's or another's, also through a link).
        internal bool AmongRuns(string data) { return Inside(data.TrimEnd('\\','/'),BenchmarkRun.Root(this)) || BenchmarkSave.Holds(this,data); }
        static bool Inside(string item,string root) {
            return item.Equals(root,StringComparison.OrdinalIgnoreCase) || item.StartsWith(root+"\\",StringComparison.OrdinalIgnoreCase);
        }
        internal ProcessStartInfo StartInfo(Profile p) {
            string failure = Check(p);
            if (failure != null) throw new InvalidOperationException(failure);
            foreach (var (what,d) in new[]{("Shader cache",Cache(p)),("Pipeline cache",Pipelines(p)),("Saves and settings",Data(p)),("Logs",Logs(p)),("Temporary files",Temp(p))})
                try { Directory.CreateDirectory(d); }
                catch (Exception e) when (e is IOException || e is UnauthorizedAccessException || e is NotSupportedException) {
                    throw new InvalidOperationException("The folder \""+what+"\" cannot be used: "+d+". Choose another under Game files, or allow writing to it.");
                }
            var args = new List<string>{"run",GameExe(p),"--execute","--console",p.Console};
            if (Stream(p) != "Automatic") { args.Add("--stream-budget"); args.Add(Stream(p)); }
            if (p.CardBudget != "Automatic") { args.Add("--card-budget"); args.Add(p.CardBudget); }
            var start = new ProcessStartInfo(Runtime,String.Join(" ",args.Select(Quote))) {
                WorkingDirectory=Root, UseShellExecute=false, CreateNoWindow=true,
                RedirectStandardOutput=true, RedirectStandardError=true
            };
            foreach (var pair in p.Advanced) {
                // A player name the runtime would refuse is not passed on (it would show Player).
                if (Regex.IsMatch(pair.Key, @"^LARP_[A-Z0-9_]+$") && !Managed(pair.Key))
                    Set(start,pair.Key,pair.Key.Equals(Launcher.NameKey,StringComparison.OrdinalIgnoreCase) ? Launcher.UsableName(pair.Value) : pair.Value);
            }
            Set(start,"LARP_GAME_DIR",Path.GetDirectoryName(GameExe(p)));
            Set(start,"LARP_CACHE_DIR",Cache(p)); Set(start,"LARP_PIPELINE_CACHE_DIR",Pipelines(p)); Set(start,"LARP_DATA_DIR",Data(p));
            Set(start,"LARP_SHADER_REPLACE",Shaders); Set(start,"LARP_DLSS_PATH",Full(p.Dlss)); Set(start,"LARP_FSR_PATH",Full(p.Fsr)); Set(start,"LARP_SDL_PATH",Bin);
            var plan = Plan(p);
            Set(start,LimitKey,plan.Cap); Set(start,ScreenKey,ScreenName(p));
            Set(start,"LARP_NO_RT",p.RayTracing ? "0" : "1"); Set(start,"LARP_RESOLUTION",Output(p));
            Set(start,"LARP_FRAME_RATE",p.TitleCap=="Title default" ? "" : p.TitleCap);
            Set(start,"LARP_UPSCALER",p.Upscaler); Set(start,"LARP_UPSCALER_SCALE",Scale(p.Quality));
            Set(start,"LARP_FRAME_GENERATION",plan.FrameGen); Set(start,"LARP_FRAME_GENERATOR",p.Generator); Set(start,"LARP_DISPLAY_MODE",p.Display);
            Set(start,"LARP_CONTROLS_INI",ControlFile(p));
            Set(start,"LARP_WARM",p.Warmup=="Full warmup" ? "0" : p.Warmup=="Report only" ? "report" : "used");
            Set(start,"LARP_KEPT_ORDER",p.MipEviction switch {
                "Title-guided" => "1",
                "Title-guided + report" => "1+report",
                "Least recently used" => "0",
                _ => "report"
            });
            Set(start,"LARP_TEXTURE_PRESSURE",p.TextureBrake switch { "Automatic" => "auto", "On" => "on", _ => "off" });
            Set(start,"LARP_DLSS_PRESET",Preset(p));
            Set(start,"LARP_RAY_RECONSTRUCTION",p.RayReconstruction ? "1" : "0");
            if (p.DiagnosticMode) { Set(start,"LARP_D3D12_DRED","1"); Set(start,"LARP_HITCH_LOG","1"); }
            if (p.SmallVramMargin) Set(start,"LARP_VRAM_MARGIN_MB",VramMargin());
            // Switched on in the game's own file (its F10 menu can do that too): the threads it is
            // safe with. The launcher itself refuses to save the pair (RefuseSetting).
            if (ThreadsLowered(p)) Set(start,ThreadsKey,AsyncThreads.ToString());
            // The runtime keeps asynchronous compute off unless told: the game's own setting is not enough.
            if (AsyncCompute(p) && !p.Advanced.ContainsKey(AsyncComputeSwitch)) Set(start,AsyncComputeSwitch,"1");
            string mods = new ModStore(Root).LiveFor(p.ModProfile);
            Set(start,"LARP_MOD_PROFILE",p.ModsEnabled ? mods : null);
            if (!p.ModsEnabled) Set(start,"LARP_NO_MODS","1"); else if (mods != null) Set(start,"LARP_NO_MODS",null);
            // 1.3.58: the player name, for the profile's mods that read theirs from a variable.
            string playerName;
            if (p.ModsEnabled && mods != null && p.NameInMods && p.Advanced.TryGetValue(Launcher.NameKey,out playerName))
                foreach (var pair in ModNames.Environment(new ModStore(Root).Profiles().FirstOrDefault(x => x.Id == p.ModProfile),playerName)) Set(start,pair.Key,pair.Value);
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

