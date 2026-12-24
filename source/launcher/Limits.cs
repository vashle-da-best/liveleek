using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Windows.Forms;

namespace Liveleek {
    /// What the launcher works out of the profile and this PC before a start, so that a setting
    /// does what its row says (1.3.58): the frame-rate limit with frame generation, the video
    /// memory kept free, the DLSS preset, and the recording threads beside asynchronous compute.
    internal sealed partial class Install {
        // ---- the frame-rate limit --------------------------------------------------------------

        /// Pictures shown a second at most, generated ones included; the runtime takes "auto" (just
        /// under the refresh of the screen the window is on, followed when it moves) or 30 to 360. Kept in Profile.Advanced under its own
        /// name, so Settings, Advanced and an older launcher all mean the same. LARP_HOST_FRAME_RATE,
        /// which the limit went to before 1.3.58, had no reader in the runtime and limited nothing.
        internal const string LimitKey="LARP_FRAME_CAP";
        /// The runtime holds the game itself to the limit over the pictures shown for each of its
        /// frames: 60 with 4x left it 15. The factor gives way before the game goes under this. For a
        /// factor chosen during play the runtime has the same floor (framecap.rs).
        internal const int LeastGameRate=30;

        /// The refresh rate of a screen by its Windows name (null: the primary one), 0 if not known.
        internal static Func<string,int> ScreenRefresh=ReadRefresh;
        [StructLayout(LayoutKind.Sequential,CharSet=CharSet.Unicode)]
        struct DisplayMode {
            [MarshalAs(UnmanagedType.ByValTStr,SizeConst=32)] public string DeviceName;
            public ushort SpecVersion, DriverVersion, Size, DriverExtra;
            public uint Fields;
            public int X, Y;
            public uint Orientation, FixedOutput;
            public short Color, Duplex, YResolution, TTOption, Collate;
            [MarshalAs(UnmanagedType.ByValTStr,SizeConst=32)] public string FormName;
            public ushort LogPixels;
            public uint BitsPerPel, Width, Height, Flags, Frequency, IcmMethod, IcmIntent, MediaType, DitherType, Reserved1, Reserved2, PanningWidth, PanningHeight;
        }
        [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern bool EnumDisplaySettingsW(string device,int mode,ref DisplayMode found);
        static int ReadRefresh(string device) {
            var mode=new DisplayMode { Size=(ushort)Marshal.SizeOf<DisplayMode>() };
            // (0 and 1 are "the hardware's default".)
            return EnumDisplaySettingsW(device,-1,ref mode) && mode.Frequency>1 ? (int)mode.Frequency : 0;
        }
        /// The screens of this PC.
        internal static Func<(string Name,bool Primary)[]> Screens=()=>Screen.AllScreens.Select(s=>(s.DeviceName,s.Primary)).ToArray();
        /// The screen the launcher puts the game on, as a Windows name; null for the primary one,
        /// also when the chosen one is not connected (Launcher does the same).
        internal static string ScreenOf(Profile p) {
            return Screens().Any(s=>s.Name==p.Monitor && !s.Primary) ? p.Monitor : null;
        }
        /// The game asks whether its screen is in HDR before its window has been put on that screen:
        /// the runtime answers for the screen this names. The primary one is named too.
        internal const string ScreenKey="LARP_SCREEN";
        internal static string ScreenName(Profile p) { return ScreenOf(p) ?? Screens().Where(s=>s.Primary).Select(s=>s.Name).FirstOrDefault(); }

        /// What a start with this profile shows.
        internal sealed class FramePlan {
            /// Pictures shown a second at most; 0: no limit.
            public double Limit;
            /// LARP_FRAME_CAP as it is passed on.
            public string Cap;
            /// LARP_FRAME_GENERATION as it is passed on.
            public string FrameGen;
            /// Pictures for each of the game's frames: as chosen, and as the limit leaves it.
            public int Chosen, Factor;
            public bool Lowered { get { return Factor<Chosen; } }
            /// The most frames a second the game itself makes; 0: its own setting decides.
            public double Game;
        }
        /// The limit in force: the profile's, else one set for the whole of Windows.
        internal static string LimitOf(Profile p) {
            string set;
            return p.Advanced.TryGetValue(LimitKey,out set) ? set : Environment.GetEnvironmentVariable(LimitKey);
        }
        internal static FramePlan Plan(Profile p) { return Plan(p,LimitOf(p),ScreenOf(p)); }
        internal static FramePlan Plan(Profile p,string cap,string screen) {
            var plan=new FramePlan { Cap=cap, FrameGen=p.FrameGen, Chosen=Multiplier(p), Factor=Multiplier(p) };
            string text=(cap ?? "").Trim();
            double number;
            if(text.Equals("auto",StringComparison.OrdinalIgnoreCase)) {
                int hz=ScreenRefresh(screen);
                plan.Limit=hz>0 ? Math.Max(30,Math.Min(360,hz-hz*(hz/3600.0))) : 0;
            } else if(Double.TryParse(text,NumberStyles.Float,CultureInfo.InvariantCulture,out number) && number>=30 && number<=360) plan.Limit=number;
            if(plan.Limit>0) {
                int most=Math.Max(1,(int)Math.Floor(plan.Limit/LeastGameRate+0.0001));
                plan.Factor=Math.Min(plan.Factor,most);
                // Also without an upscaler: one chosen in the F10 menu brings frame generation back.
                if(FactorOf(p.FrameGen)>most) plan.FrameGen=most==1 ? "off" : most+"x";
            }
            int own;
            plan.Game=Int32.TryParse(p.TitleCap,out own) ? own : 0;
            if(plan.Limit>0) { double left=plan.Limit/plan.Factor; plan.Game=plan.Game>0 ? Math.Min(plan.Game,left) : left; }
            return plan;
        }
        /// "4x" as 4; 1 for "off" and anything else.
        static int FactorOf(string frameGen) {
            int m;
            return !String.IsNullOrEmpty(frameGen) && Int32.TryParse(frameGen.TrimEnd('x','X'),out m) && m>=2 ? m : 1;
        }
        static string Whole(double rate) { return Math.Floor(rate+0.05).ToString("0",CultureInfo.InvariantCulture); }
        /// The home page's figure: what holds the game itself, and the limit on what is shown.
        internal static string RateLine(Profile p) {
            var plan=Plan(p);
            // The title's cap is a limit too, only not one on what is shown.
            return plan.Limit<=0 && plan.Game>0 ? "Game up to "+Whole(plan.Game) : "Game "+(plan.Game>0 ? Whole(plan.Game) : "default")+" · "+(plan.Limit>0 ? "limit "+Whole(plan.Limit) : "no limit");
        }
        /// The home page's "Upscaler / FG", with the factor that is really used.
        internal static string RenderingLine(Profile p) {
            var plan=Plan(p);
            return (p.Upscaler ?? "off").ToUpperInvariant()+" / "+(plan.Factor==1 ? "Off" : plan.Factor+"x");
        }
        /// Said under the limit: what it does with the frame generation chosen. "" without a limit.
        internal static string LimitNote(Profile p) {
            var plan=Plan(p);
            if(plan.Limit<=0) return "";
            if(plan.Lowered) return " Now: frame generation goes from "+plan.Chosen+"x to "+(plan.Factor==1 ? "off" : plan.Factor+"x")+", because more would leave the game itself under "+LeastGameRate+" frames a second.";
            return plan.Factor>1 ? " Now: "+Whole(plan.Limit)+" shown, so the game itself is held to "+Whole(plan.Limit/plan.Factor)+"." : "";
        }
        /// Said under frame generation: what the factor comes to on this screen.
        internal static string FactorNote(Profile p) {
            int asked=FactorOf(p.FrameGen);
            if(asked==1) return "";
            if(p.Upscaler=="off") return " Now: it needs an upscaler, and none is chosen.";
            var plan=Plan(p);
            int hz=ScreenRefresh(ScreenOf(p));
            string text=plan.Chosen<asked ? " Now: this generator makes one picture for each frame, so 2x." : "";
            if(plan.Factor<2) return text+" Now: off, because of the frame-rate limit.";
            int shown=30*plan.Factor;
            return text+" With the game at 30, "+plan.Factor+"x shows "+shown+" a second"+(hz<=0 ? "." : shown>hz ? ", more than your screen's "+hz+"." : "; your screen shows "+hz+".");
        }

        // ---- the DLSS preset -------------------------------------------------------------------

        internal const string AutomaticPreset="Automatic";
        /// Which preset is asked of DLSS. Automatic follows the upscaling quality as NVIDIA's DLSS
        /// programming guide names the defaults: K for DLAA (native), quality and balanced, M for
        /// performance, L for ultra performance. Blank is the runtime's default, M.
        internal static string Preset(Profile p) {
            string set=(p.DlssPreset ?? "").Trim();
            if(set.Length==0) return "M";
            if(!set.Equals(AutomaticPreset,StringComparison.OrdinalIgnoreCase)) return set;
            switch(p.Quality) {
                case "native": case "ultra quality": case "quality": case "balanced": return "K";
                case "ultra performance": return "L";
                default: return "M";
            }
        }
        internal static string PresetNote(Profile p) {
            if(p.RayReconstruction) return "Not used while DLSS Ray Reconstruction is on: that brings its own model.";
            bool automatic=AutomaticPreset.Equals((p.DlssPreset ?? "").Trim(),StringComparison.OrdinalIgnoreCase);
            return "Automatic follows the upscaling quality, as NVIDIA's guide does: K for native, quality and balanced, M for performance, L for ultra performance."+
                (automatic ? " Now: "+Preset(p)+"." : "")+" M and L cost more on RTX 20 and 30 cards.";
        }

        // ---- video memory ----------------------------------------------------------------------

        /// Under this the runtime keeps 1,536 MB free, above it a sixteenth of the budget (cardmem.rs).
        const int SmallCardMiB=14*1024;
        /// What "Use more VRAM" keeps free on a card under 14 GB. "small" (about 330 MB there) was
        /// tried first and brought freezes and lowered texture detail; 900 did not (feature ledger).
        internal const string MoreVramMargin="900";
        /// The dedicated memory of the largest graphics card in use, in MiB; 0 if not known.
        internal static Func<int> CardMiB=CardMemory.Largest;
        /// LARP_VRAM_MARGIN_MB for "Use more VRAM". A card of unknown size counts as a small one.
        internal static string VramMargin() { return CardMiB()>=SmallCardMiB ? "small" : MoreVramMargin; }
        internal static string VramNote() {
            return VramMargin()==MoreVramMargin
                ? "Keeps 900 MB of the card's memory free instead of 1,536, so more textures stay loaded and fewer are loaded again. It does not raise the frame rate. Best without other programs that use the card."
                : "Keeps about 3% of the card's memory free instead of 6%, so more textures stay loaded. It does not raise the frame rate. If the game runs out of room once, the usual reserve is back until you close it.";
        }

        // ---- asynchronous compute and the recording threads --------------------------------------

        internal const string AsyncComputeKey="async_compute_enabled", AsyncComputeSwitch="LARP_ASYNC_COMPUTE", ThreadsKey="LARP_SUBRENDER_WORKERS";
        /// The game has twelve slots for its recording threads and uses two for each while
        /// asynchronous compute is on. Its own five threads fit; the runtime's eight would not.
        internal const int AsyncThreads=5;
        /// How many threads the game records with, by the runtime's rule (subrender.rs): eight
        /// unless set, five on processors with six threads or fewer and for a value it refuses.
        internal static int RecordingThreads(string set,int processors) {
            int n;
            if(String.IsNullOrEmpty(set)) return processors<=6 ? 5 : 8;
            return Int32.TryParse(set.Trim(),out n) && n>=6 && n<=8 ? n : 5;
        }
        internal static int RecordingThreads(Profile p) {
            string set;
            return RecordingThreads(p.Advanced.TryGetValue(ThreadsKey,out set) ? set : Environment.GetEnvironmentVariable(ThreadsKey),Environment.ProcessorCount);
        }
        /// Asynchronous compute switched on in the game's own settings file.
        internal bool AsyncCompute(Profile p) {
            try { string value; return ReadIni(SettingsFile(p)).TryGetValue(AsyncComputeKey,out value) && value.Trim().Equals("on",StringComparison.OrdinalIgnoreCase); }
            catch(IOException) { return false; } catch(UnauthorizedAccessException) { return false; }
        }
        /// Beside "Ready to play" on the home page: what this start does otherwise than was chosen.
        internal string ReadyLine(Profile p) { return ThreadsLowered(p) ? AsyncThreads+" recording threads: asynchronous compute is on" : "Game files checked"; }
        /// A start with this profile records with fewer threads, for asynchronous compute's sake.
        internal bool ThreadsLowered(Profile p) { return RecordingThreads(p)>AsyncThreads && AsyncCompute(p); }
        /// A game setting about to be saved: refuses what is not safe beside the profile.
        internal static void RefuseSetting(Profile p,string key,string value) {
            int threads=RecordingThreads(p);
            if(key==AsyncComputeKey && value=="on" && threads>AsyncThreads)
                throw new InvalidOperationException("Not saved. Asynchronous compute is not safe while the game records with "+threads+" threads, as it does on this PC. Set "+ThreadsKey+" to 5 on Advanced first; that may cost frame rate.");
        }
        /// An Advanced variable about to be saved (null or blank: cleared).
        internal void RefuseVariable(Profile p,string key,string value) {
            value=String.IsNullOrWhiteSpace(value) ? null : value.Trim();
            if(key.Equals(ThreadsKey,StringComparison.OrdinalIgnoreCase) && RecordingThreads(value ?? Environment.GetEnvironmentVariable(ThreadsKey),Environment.ProcessorCount)>AsyncThreads && AsyncCompute(p))
                throw new InvalidOperationException("Not saved. More than 5 recording threads are not safe with asynchronous compute, which is on. Set Asynchronous compute back to default on the Game tab first.");
            if(key.Equals(LimitKey,StringComparison.OrdinalIgnoreCase) && value!=null) {
                double cap;
                bool word=new[]{"off","0","none","auto"}.Contains(value.ToLowerInvariant());
                if(!word && !(Double.TryParse(value,NumberStyles.Float,CultureInfo.InvariantCulture,out cap) && cap>=30 && cap<=360))
                    throw new InvalidOperationException("Not saved. The frame-rate limit is off, auto, or a number from 30 to 360.");
            }
        }
    }

    /// The graphics cards' own memory, asked of DXGI: the figure the runtime goes by. The registry
    /// keeps cards that were taken out, so it is only asked when DXGI does not answer.
    internal static class CardMemory {
        [StructLayout(LayoutKind.Sequential,CharSet=CharSet.Unicode)]
        struct AdapterDesc {
            [MarshalAs(UnmanagedType.ByValTStr,SizeConst=128)] public string Description;
            public uint Vendor, Device, SubSys, Revision;
            public UIntPtr DedicatedVideo, DedicatedSystem, SharedSystem;
            public uint LuidLow; public int LuidHigh;
            public uint Flags;
        }
        [DllImport("dxgi.dll")] static extern int CreateDXGIFactory1(ref Guid iid,out IntPtr factory);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)] delegate int EnumAdapters1(IntPtr self,uint index,out IntPtr adapter);
        [UnmanagedFunctionPointer(CallingConvention.StdCall)] delegate int GetDesc1(IntPtr self,out AdapterDesc desc);
        static T Method<T>(IntPtr self,int slot) where T:Delegate {
            return Marshal.GetDelegateForFunctionPointer<T>(Marshal.ReadIntPtr(Marshal.ReadIntPtr(self),slot*IntPtr.Size));
        }
        static int? found;
        internal static int Largest() {
            if(found.HasValue) return found.Value;
            int most=0;
            try { most=Ask(); } catch(DllNotFoundException) { } catch(EntryPointNotFoundException) { } catch(COMException) { }
            if(most<=0) most=LiveleekHardware.HardwareAdvisor.DetectLocal().VramMiB;
            found=most;
            return most;
        }
        static int Ask() {
            var iid=new Guid("770aae78-f26f-4dba-a829-253c83d1b387"); // IDXGIFactory1
            IntPtr factory;
            if(CreateDXGIFactory1(ref iid,out factory)<0 || factory==IntPtr.Zero) return 0;
            try {
                // Slots of the two interfaces' tables: IDXGIFactory1::EnumAdapters1, IDXGIAdapter1::GetDesc1.
                var next=Method<EnumAdapters1>(factory,12);
                long most=0;
                IntPtr adapter;
                for(uint i=0;i<32 && next(factory,i,out adapter)>=0 && adapter!=IntPtr.Zero;i++) {
                    try {
                        AdapterDesc desc;
                        // Flag 2: Windows' own software adapter.
                        if(Method<GetDesc1>(adapter,10)(adapter,out desc)>=0 && (desc.Flags & 2)==0) most=Math.Max(most,(long)(desc.DedicatedVideo.ToUInt64()>>20));
                    } finally { Marshal.Release(adapter); }
                }
                return (int)Math.Min(most,Int32.MaxValue);
            } finally { Marshal.Release(factory); }
        }
    }
}
