using System;
using System.Collections.Generic;
using System.Globalization;
using System.Linq;
using System.Text.Json;
using System.Text.RegularExpressions;
using LiveleekHardware;

namespace Liveleek {
    // Advice after a benchmark (1.3.58): what held the run back, and which settings are worth
    // changing on this PC. The figures, limits and possible changes are data (Resources/advice.json,
    // each with its source); this file only applies them. Nothing here changes a setting: that is
    // AdviceApply.cs, and only after a click.

    /// The PC as far as the advice goes by it.
    internal sealed class AdvicePc {
        /// "RTX 5070 Ti", "RX 9070 XT"; empty when Windows names none we know.
        public string Card="", Maker="", Processor="";
        public int MiB, Threads, Hz, Score;
        public bool DlssGeneration, RayTracing;
        internal bool Rtx { get { return Card.StartsWith("RTX ",StringComparison.Ordinal); } }
        internal string Gigabytes { get { return Math.Round(MiB/1024.0).ToString("0",CultureInfo.InvariantCulture)+" GB"; } }
        /// `primary`: the game runs on the screen the snapshot tells of. The refresh rate of
        /// another one is not known here.
        internal static AdvicePc From(HardwareSnapshot hw,bool primary) {
            var pc=new AdvicePc { Processor=hw.CpuName=="Unknown CPU" ? "" : hw.CpuName, Threads=hw.LogicalCores, Hz=primary ? hw.ScreenRefreshHz : 0 };
            if(hw.Vendor==GpuVendor.Unknown || hw.Arch==GpuArchitecture.Unknown) return pc;
            string name=HardwareAdvisor.PlainName(hw.GpuName);
            pc.Card=Regex.Replace(Regex.Replace(name,@"\b(NVIDIA|GeForce|AMD|Radeon|Intel|Graphics|GPU)\b"," ",RegexOptions.IgnoreCase),@"\s+"," ").Trim();
            if(pc.Card.Length==0) pc.Card=name;
            pc.Maker=hw.Vendor==GpuVendor.Nvidia ? "NVIDIA" : hw.Vendor==GpuVendor.Amd ? "AMD" : "Intel";
            pc.MiB=hw.VramMiB; pc.Score=hw.GpuScore; pc.DlssGeneration=hw.SupportsDlssFg; pc.RayTracing=hw.HasHardwareRt;
            return pc;
        }
        /// The card Windows lists must fit the memory the run was given. One taken out of the PC
        /// can still be listed, and advice for that one would be wrong.
        internal void Doubt(double? budgetMb,bool ownLimit) {
            if(budgetMb==null || MiB<=0) return;
            if(budgetMb>MiB*1.03 || !ownLimit && budgetMb<MiB*0.5) { Card=Maker=""; MiB=Score=0; DlssGeneration=RayTracing=false; }
        }
        internal string Line() {
            var parts=new List<string> { Card.Length==0 ? "graphics card not recognised" : Card+(MiB>0 ? " ("+Gigabytes+")" : "") };
            if(Processor.Length>0) parts.Add(Processor);
            if(Threads>0) parts.Add(Threads+" threads");
            if(Hz>0) parts.Add("screen "+Hz+" Hz");
            return String.Join(", ",parts);
        }
        internal string Key() { return String.Join("|",Card,MiB,Processor,Threads,Hz); }
    }

    /// One setting before and after. A key is a property of Profile, or "Advanced." and a variable;
    /// null is a variable that is not set.
    internal sealed class AdviceChange {
        public string Key { get; set; }
        public string From { get; set; }
        public string To { get; set; }

        const string Variable="Advanced.";
        internal static string Get(Profile p,string key) {
            if(key.StartsWith(Variable,StringComparison.Ordinal)) { string v; return p.Advanced.TryGetValue(key.Substring(Variable.Length),out v) ? v : null; }
            object value=Property(key).GetValue(p);
            return value is bool on ? (on ? "true" : "false") : (string)value;
        }
        internal static void Set(Profile p,string key,string value) {
            if(key.StartsWith(Variable,StringComparison.Ordinal)) {
                string name=key.Substring(Variable.Length);
                if(value==null) p.Advanced.Remove(name); else p.Advanced[name]=value;
                return;
            }
            var property=Property(key);
            property.SetValue(p,property.PropertyType==typeof(bool) ? value=="true" : (object)value);
        }
        static System.Reflection.PropertyInfo Property(string key) { return typeof(Profile).GetProperty(key) ?? throw new ArgumentException("Unknown setting: "+key); }

        /// As the rows of Settings call them.
        static readonly Dictionary<string,string> Names=new Dictionary<string,string> {
            {"SmallVramMargin","Use more VRAM"}, {"DiagnosticMode","Diagnostic mode"}, {"TextureBrake","Lower texture detail when VRAM is full"},
            {"StreamBudget","Stream budget"}, {"DlssPreset","DLSS model preset"}, {"Quality","Upscaling quality"},
            {"Resolution","Output resolution"}, {"RayReconstruction","DLSS Ray Reconstruction"}, {"Console","Console profile"}, {"RayTracing","Ray tracing"},
            {"FrameGen","Frame generation"}, {"Generator","Frame generator"}, {"Advanced.LARP_TEXTURE_DETAIL","Texture detail"},
            {"Advanced.LARP_FRAME_PACING","Even frame pacing"},
        };
        internal string Setting { get { string name; return Names.TryGetValue(Key,out name) ? name : Key.Replace(Variable,"")+" (Advanced)"; } }
        internal string Shown(string value) {
            if(value==null) return Key=="Advanced.LARP_TEXTURE_DETAIL" ? "Full" : Key=="Advanced.LARP_FRAME_PACING" ? "Off" : "Not set";
            if(value=="true" || value=="false") return value=="true" ? "On" : "Off";
            switch(Key) {
                case "Advanced.LARP_FRAME_PACING": return "On";
                case "Console": return value=="series-s" ? "Series S" : "Series X";
                case "Resolution": return Regex.IsMatch(value,@"^\d+x\d+$") ? value.Replace("x"," × ") : value;
                case "StreamBudget": return Regex.IsMatch(value,@"^\d+$") ? value+" MB" : value;
                case "Generator": return value.ToUpperInvariant();
                case "Quality": case "FrameGen": return value.Length==0 ? value : Char.ToUpperInvariant(value[0])+value.Substring(1);
                default: return value;
            }
        }
    }

    /// One suggestion, as the page is sent it.
    internal sealed class AdviceItem {
        public string id { get; set; }
        public string setting { get; set; }
        public string now { get; set; }
        public string then { get; set; }
        public string why { get; set; }
        public string effect { get; set; }
        public string basis { get; set; }
        public string cost { get; set; }
        public bool ticked { get; set; }
        internal readonly List<AdviceChange> Changes=new List<AdviceChange>();
        /// The parts of the route it helps in, where that is not the whole run; else empty.
        internal string Only="";
        internal string Group;
        internal int Picture, LastStep;
        internal bool Repair;
        /// Score: milliseconds a frame weighed by confidence, less the price of the picture.
        /// Low and High: frames a second.
        internal double Score, Low, High;
    }

    /// What the advice is worked out from: the run's own figures, the settings it was started with
    /// and the PC it ran on.
    internal sealed class AdviceCase {
        internal BenchmarkRun.Result Result;
        internal Profile Used;
        internal AdvicePc Pc;
        /// texture_detail in the game's own settings file, where no variable decides it.
        internal string TextureDetail="";
        /// The game's own settings files as one text (Launcher.GamePrint).
        internal string Game="";
        /// The files frame generation needs are there.
        internal bool DlssGeneration, FsrGeneration;
        /// The game runs on the primary screen.
        internal bool Primary=true;
        internal Func<string,string> Windows=Environment.GetEnvironmentVariable;
    }

    internal sealed class Advice {
        /// unusable, good, headroom, card, processor, mixed, memory, stutter, cap, pacing or unknown.
        internal string Limit="unusable";
        internal string Said="", Figures="", Note="", PcLine="", PcKey="", Print="";
        internal bool Usable { get { return Limit!="unusable"; } }
        internal bool Optional { get { return Limit=="headroom"; } }
        internal List<AdviceItem> Items=new List<AdviceItem>();
        /// "Keep my settings" is remembered under this.
        internal string Key { get { return Hash(Print+"\n"+PcKey); } }

        // ---- the data --------------------------------------------------------------------------

        static readonly Lazy<JsonElement> data=new Lazy<JsonElement>(()=>{ using(var doc=JsonDocument.Parse(Install.Resource("Liveleek.Advice"))) return doc.RootElement.Clone(); });
        internal static JsonElement Data { get { return data.Value; } }
        static readonly Lazy<Dictionary<string,double>> bounds=new Lazy<Dictionary<string,double>>(()=>Data.GetProperty("thresholds").EnumerateObject().ToDictionary(x=>x.Name,x=>x.Value.GetProperty("value").GetDouble()));
        internal static double Bound(string name) { return bounds.Value[name]; }
        static JsonElement? Part(JsonElement at,string name) { return at.ValueKind==JsonValueKind.Object && at.TryGetProperty(name,out var v) ? v : (JsonElement?)null; }
        static string Text(JsonElement at,string name) { return Part(at,name) is JsonElement v && v.ValueKind==JsonValueKind.String ? v.GetString() : ""; }
        static double Number(JsonElement at,string name) { return at.GetProperty(name).GetDouble(); }
        static string[] Words(JsonElement list) { return list.EnumerateArray().Select(Word).ToArray(); }
        /// A value as AdviceChange has it.
        static string Word(JsonElement v) {
            switch(v.ValueKind) {
                case JsonValueKind.Null: return null;
                case JsonValueKind.True: return "true";
                case JsonValueKind.False: return "false";
                case JsonValueKind.String: return v.GetString();
                default: return v.GetRawText();
            }
        }
        static string TestedCard { get { return Text(Data.GetProperty("evidence"),"card"); } }

        // ---- the settings a run depends on -----------------------------------------------------

        static readonly string[] Matters={ "Console","RayTracing","Resolution","TitleCap","Upscaler","Quality","FrameGen","Generator","StreamBudget","CardBudget","Warmup","MipEviction",
            "TexturePressure","DlssPreset","RayReconstruction","DiagnosticMode","SmallVramMargin" };
        /// "Automatic" of "Lower texture detail", in launchers that have it: kept in Advanced, but not a
        /// variable of the runtime.
        const string TextureAuto="LIVELEEK_TEXTURE_PRESSURE";
        /// The settings that can change a run's figures, as one text: two profiles with the same
        /// text run alike. Paths, the player's name and the launcher's own entries are not in it.
        /// `game`: the same of the game's own settings files, which the run gets copies of.
        internal static string PrintOf(Profile p,string game) {
            return String.Join("\n",Matters.Select(k=>k+"="+AdviceChange.Get(p,k)).Append("Game="+game).Concat(p.Advanced
                .Where(v=>(v.Key.StartsWith("LARP_",StringComparison.OrdinalIgnoreCase) || v.Key.Equals(TextureAuto,StringComparison.OrdinalIgnoreCase)) && !v.Key.Equals(Launcher.NameKey,StringComparison.OrdinalIgnoreCase) && !String.IsNullOrWhiteSpace(v.Value))
                .OrderBy(v=>v.Key,StringComparer.OrdinalIgnoreCase).Select(v=>v.Key.ToUpperInvariant()+"="+v.Value.Trim())));
        }
        internal static string Hash(string text) { return Convert.ToHexString(System.Security.Cryptography.SHA256.HashData(System.Text.Encoding.UTF8.GetBytes(text))).Substring(0,24); }

        // ---- the run -----------------------------------------------------------------------------

        /// One measured part of the route.
        sealed class Stretch {
            internal BenchmarkRun.Zone Zone;
            internal string Kind;
            internal double Fps, Ms, Worst;
            /// Of a frame's time, the share the card waited; of its budget, the memory left.
            internal double? Waits, Free, FreeMb;
            /// Uneven: slow only by its late frames. The typical one was in time.
            internal bool Slow, Uneven, Froze, Tight;
            internal string In { get { return String.IsNullOrWhiteSpace(Zone.name) ? "" : " in "+Zone.name; } }
        }
        static Stretch Look(BenchmarkRun.Zone z,double? cap,bool paced) {
            var s=new Stretch { Zone=z, Fps=z.fps.Value, Ms=1000/z.fps.Value, Worst=z.worst ?? 0 };
            double median=z.median ?? s.Ms;
            if(z.empty!=null) s.Waits=Math.Min(1,z.empty.Value/s.Ms);
            if(z.memory!=null && z.budget!=null) { s.FreeMb=z.budget-z.memory; s.Free=s.FreeMb/z.budget; }
            s.Tight=s.Free<Bound("memoryTightShare");
            double minutes=z.frames.Value*s.Ms/60000, over=z.over100 ?? 0;
            s.Froze=z.worst>=Bound("longFrameMs") || over>=Bound("longFramesLeast") && over/minutes>=Bound("longFramesPerMinute");
            // With a limit of 30 a frame that is on time can take a little over 33.3 ms.
            s.Slow=median>Bound("goodMedianMs") || !(cap<=31) && z.within33<Bound("goodWithin33");
            s.Uneven=s.Slow && median<=Bound("goodMedianMs");
            // Memory before the card: a full card looks busy too. Even pacing keeps the card waiting on
            // purpose, but never holds a frame for longer than 50 ms. A limit of 30 and more explains no
            // late frames: only one that the average reached held the run back, not one that most frames did.
            s.Kind=cap!=null && (cap<30 ? Math.Max(s.Fps,1000/median) : s.Fps)>Bound("capReachedShare")*cap ? "cap" : s.Tight ? "memory" : s.Waits==null ? "unknown"
                : paced && s.Waits>=Bound("cardLimitedMaxEmpty") && s.Ms<=51 ? "pacing" : s.Waits<Bound("cardLimitedMaxEmpty") ? "card" : s.Waits>=Bound("processorLimitedMinEmpty") ? "processor" : "mixed";
            return s;
        }

        static string N(double v,string form="0.#") { return v.ToString(form,CultureInfo.InvariantCulture); }
        static string Percent(double share) { return N(Math.Max(0,share)*100,share<0.1 ? "0.#" : "0")+" %"; }
        internal static string Seconds(double ms) { return N(ms/1000,"0.0#")+" s"; }

        internal static Advice Make(AdviceCase c) {
            var a=new Advice { Print=PrintOf(c.Used,c.Game) };
            var r=c.Result;
            var usable=r.provisional ? new List<BenchmarkRun.Zone>() : r.zones.Where(z=>z.completed && z.fps!=null && z.frames>=Bound("minZoneFrames")).ToList();
            if(usable.Count>0) c.Pc.Doubt(usable.Max(z=>z.budget),Int32.TryParse(c.Used.CardBudget,out _));
            a.PcKey=c.Pc.Key(); a.PcLine=c.Pc.Line();
            if(usable.Count==0) {
                a.Said=r.provisional ? "The game ended before the run was closed in good order, so there is no advice." : "This run has no figures that advice could go by.";
                return a;
            }
            var limit=Cap(c);
            bool paced=Switch(c,"LARP_FRAME_PACING").Equals("smooth",StringComparison.OrdinalIgnoreCase) && (c.Result.frameGeneration=="off" || c.Result.frameGeneration.Length==0);
            var parts=usable.Select(z=>Look(z,limit.Rate,paced)).ToList();
            var slow=parts.Where(p=>p.Slow).ToList();
            bool froze=parts.Any(p=>p.Froze), tight=parts.Any(p=>p.Tight);
            if(slow.Count>0) a.Limit=slow.GroupBy(p=>p.Kind).OrderByDescending(g=>g.Sum(p=>Math.Max(p.Ms-1000/30.0,0.1))).First().Key;
            else if(froze) a.Limit=tight ? "memory" : "stutter";
            else a.Limit=r.finished && usable.Count==r.zones.Count && parts.All(p=>p.Waits>=Bound("headroomEmpty") && p.Free>=Bound("headroomMemory")) ? "headroom" : "good";
            a.Say(parts,slow,froze,limit.Rate);
            // Slow parts held back by something else than the run as a whole, where a setting can help.
            var others=slow.Where(p=>Side(p.Kind)!=Side(a.Limit) && (Side(p.Kind)=="card" || p.Kind=="pacing")).ToList();
            if(a.Limit!="good") a.Choose(c,parts,others,froze,tight);
            a.Remark(c,parts,slow,others);
            return a;
        }
        /// "mixed" is on the card's side too: what helps the card helps there.
        static string Side(string kind) { return kind=="mixed" ? "card" : kind; }
        /// "Downtown, Port road and House".
        static string Names(IEnumerable<Stretch> parts) {
            var names=parts.Select(p=>p.Zone.name).ToList();
            if(names.Any(String.IsNullOrWhiteSpace)) return names.Count==1 ? "one part" : names.Count+" parts";
            return names.Count==1 ? names[0] : String.Join(", ",names.Take(names.Count-1))+" and "+names[names.Count-1];
        }

        /// The limit on pictures shown; null where there is none, or it goes by a screen not known here.
        static double? ShownCap(AdviceCase c) {
            double shown; int hz=c.Pc.Hz;
            if(AutoCap(c)) shown=hz-hz*(hz/3600.0);
            else if(!Double.TryParse(Switch(c,"LARP_FRAME_CAP"),NumberStyles.Float,CultureInfo.InvariantCulture,out shown)) shown=0;
            return shown<30 || shown>360 ? (double?)null : shown;
        }
        static bool AutoCap(AdviceCase c) { return Switch(c,"LARP_FRAME_CAP").Equals("auto",StringComparison.OrdinalIgnoreCase); }
        /// The most frames a second the game was let make: its own limit, or the one on the pictures
        /// shown (LARP_FRAME_CAP), which holds the game to it over the pictures made of each frame.
        static (double? Rate,bool Shown) Cap(AdviceCase c) {
            if(!(ShownCap(c) is double shown)) return (c.Result.cap,false);
            double game=shown/Made(c);
            return c.Result.cap<=game ? (c.Result.cap,false) : (game,true);
        }

        /// Pictures for each of the game's own frames as the run had them. The launcher lowers the factor
        /// under a limit, and the F10 menu can change it.
        static int Made(AdviceCase c) {
            var each=Regex.Match(c.Result.frameGeneration,@"\b(\d)x");
            return each.Success ? Math.Max(1,Int32.Parse(each.Groups[1].Value)) : 1;
        }
        /// What held one part back, in half a sentence.
        static string Held(Stretch p) {
            switch(p.Kind) {
                case "card": return "where your graphics card was the limit";
                case "processor": return "where the graphics card waited "+Percent(p.Waits.Value)+" of the time for the processor side";
                case "mixed": return "where both sides held it back";
                case "memory": return "where your graphics card's memory was nearly full";
                case "cap": return "where the frame-rate limit held it back";
                case "pacing": return "where “Even frame pacing” held frames back";
                default: return "and its figures do not show what held it back";
            }
        }
        /// The part the main sentence is about: the slowest of those that the limit named holds back, so
        /// that the reason given is that part's own.
        static Stretch About(List<Stretch> parts,List<Stretch> slow,string limit) {
            var shows=slow.Where(p=>p.Kind==limit).ToList();
            return (shows.Count>0 ? shows : slow.Count>0 ? slow : parts).OrderBy(p=>p.Fps).First();
        }

        void Say(List<Stretch> parts,List<Stretch> slow,bool froze,double? cap) {
            var least=About(parts,slow,Limit); var slowest=parts.OrderBy(p=>p.Fps).First();
            var shows=slow.Where(p=>p.Kind==Limit).ToList();
            var longest=parts.OrderByDescending(p=>p.Worst).First();
            string freezes=longest.Worst>=Bound("longFrameMs") ? "froze for up to "+Seconds(longest.Worst) : "had several frames of over 0.1 s";
            string was=(least.Uneven ? "The run was uneven"+least.In+" ("+N(least.Fps)+" frames a second, but "+N(100-least.Zone.within33.Value,"0")+" % of the frames came late)" : "The run was slow"+least.In+" ("+N(least.Fps)+" frames a second)")
                +(froze ? " and "+freezes+(longest==least ? "" : longest.In) : "");
            switch(Limit) {
                case "card": Said=was+", and your graphics card was the limit: it was at work nearly all the time."; break;
                case "processor": Said=was+", and your graphics card was not the reason: it waited "+Percent(shows.Average(p=>p.Waits.Value))+" of the time for the processor side, the game's own work."; break;
                case "mixed": Said=was+", and both sides held it back: the graphics card was busy most of the time, but waited "+Percent(shows.Average(p=>p.Waits.Value))+" of it for the processor side."; break;
                case "memory": {
                    double left=least.Tight ? least.Free.Value : parts.Where(p=>p.Tight).Min(p=>p.Free.Value);
                    string full=left<=0 ? "your graphics card's memory was full" : "only "+Percent(left)+" of your graphics card's memory was left";
                    Said=(slow.Count>0 ? was : "The run was fast enough, but it "+freezes+longest.In)+", and "+full+".";
                    break;
                }
                case "stutter": Said="The run was fast enough, but it "+freezes+longest.In+", and its figures do not show why."; break;
                case "cap": Said="The run was held back by a frame-rate limit, which let the game make "+N(cap.Value,"0")+" frames a second, not by your PC."; break;
                case "pacing": Said=was+" with “Even frame pacing” on, which holds frames back on purpose, so its figures do not show what your PC's own limit is."; break;
                case "unknown": Said=was+", and its figures do not show what held it back."; break;
                default: Said="The run went well: "+N(least.Fps)+" frames a second in its slowest part"+(String.IsNullOrWhiteSpace(least.Zone.name) ? "" : ", "+least.Zone.name)+"."; break;
            }
            // Another part can be slower still, for a reason of its own.
            if(slowest.Slow && slowest.Kind!=least.Kind && slowest.Fps<least.Fps) Said+=" The slowest part was "+(String.IsNullOrWhiteSpace(slowest.Zone.name) ? "another one" : slowest.Zone.name)+" ("+N(slowest.Fps)+" frames a second), "+Held(slowest)+".";
            const string none="not measured";
            string part=String.IsNullOrWhiteSpace(least.Zone.name) ? "" : " ("+least.Zone.name+")";
            Figures=(slowest.Fps<least.Fps ? "That part" : "Slowest part")+part+": "+N(least.Fps)+" frames a second, frames in time for a steady 30: "+
                (least.Zone.within33==null ? none : N(Math.Floor(least.Zone.within33.Value),"0")+" %")+", card waiting: "+(least.Waits==null ? none : Percent(least.Waits.Value))+
                ", card memory left: "+(least.Free==null ? none : Percent(least.Free.Value))+". Longest frame of the run: "+(longest.Worst>0 ? Seconds(longest.Worst) : none)+".";
        }

        void Remark(AdviceCase c,List<Stretch> parts,List<Stretch> slow,List<Stretch> others) {
            var say=new List<string>();
            if(!c.Result.finished) say.Add("The run did not finish. This goes by the "+(parts.Count==1 ? "one part" : parts.Count+" parts")+" it measured.");
            if(Limit=="good") say.Add(c.Result.finished ? "Your settings suit this PC." : "Nothing needs changing so far.");
            else if(Limit=="headroom") say.Add(Items.Count>0 ? "Your settings suit this PC. It had time to spare too, so a better picture is possible if you want one." : "Your settings suit this PC.");
            else if(Limit=="cap") say.Add(Cap(c).Shown ? (Made(c)>1 ? "The frame-rate limit (Settings, Launch) counts the made-up pictures too. A higher limit or less frame generation lets the game itself run faster." : "A higher frame-rate limit (Settings, Launch) lets the game run faster.")
                // The list of Title frame cap ends at 60.
                : c.Result.cap<60 ? "A higher limit (Settings, Launch, Title frame cap) lets the game run faster." : "The limit is high enough, so your settings can stay as they are.");
            else if(Limit=="pacing") say.Add(Items.Any(i=>i.id=="pacing-off") ? "Switch it off and run again to see what your PC can do." : "It is set for the whole of Windows (LARP_FRAME_PACING), so it cannot be changed here.");
            else if(Limit=="processor" && others.Count>0) {
                string there=Names(slow.Where(p=>p.Kind=="processor"));
                say.Add(Items.Any(i=>i.Only.Length==0) ? "A lower picture quality would not help in "+there+"." : "No setting we know of makes "+there+" faster, a lower picture quality included.");
            }
            else if(Items.Count==0) say.Add(Limit=="processor" ? "No setting we know of makes this faster. A lower picture quality would not help either, so your settings can stay as they are."
                : Limit=="unknown" || Limit=="stutter" ? "So nothing is suggested, and your settings can stay as they are." : "No setting we know of helps here, so your settings can stay as they are.");
            else {
                if(Limit=="processor") say.Add("A lower picture quality would not make this run faster, so none is suggested.");
                if(Side(Limit)=="card" && Items.Any(i=>i.Picture>0) && slow.Any(p=>p.Kind=="processor")) say.Add("In "+Names(slow.Where(p=>p.Kind=="processor"))+" the processor side was the limit, and a lower picture quality would not help there.");
            }
            foreach(var kind in others.GroupBy(p=>Side(p.Kind))) say.Add("In "+Names(kind)+(kind.Key=="pacing" ? " “Even frame pacing” held frames back on purpose." : " your graphics card held the game back"+
                (Items.Any(i=>i.Only.Length>0 && i.id!="pacing-off") ? "." : ", but we know of no step for that.")));
            // Steps against full memory are offered for it, whatever held the run back as a whole.
            var full=parts.Where(p=>p.Tight).ToList();
            if(full.Count>0 && Limit!="memory" && Limit!="good" && !Said.Contains("memory was nearly full")) say.Add("In "+Names(full)+" your graphics card's memory was nearly full.");
            if(Items.Count(i=>i.High>0)>1) say.Add("The gains do not simply add up.");
            if(c.Pc.Card.Length==0 && Limit!="good") say.Add("Your graphics card was not recognised, so advice that goes by the card is left out.");
            Note=String.Join(" ",say);
        }

        // ---- which changes ---------------------------------------------------------------------

        static readonly HashSet<string> KnownFrom=new HashSet<string> { "field","is","switch","isNot","aboveAutomatic","resolvedPreset","quality","orSeries","output","shownOverRefresh","automaticIdle" },
            KnownWhen=new HashSet<string> { "limits","slowestFpsUnder","slowestFpsFrom","onlyAfter","memory","notStutter","roomToShow" },
            KnownNeeds=new HashSet<string> { "maxCardMiB","minCardMiB","vendor","rtx","upscaler","upscalerOn","rayReconstruction","generator" };
        /// What frame generation itself takes of the card's memory (384 to 425 MB in the flights).
        const double GenerationMb=425;

        /// `others`: parts with a limit of their own. A step that helps only there says so, goes by
        /// those parts alone and is not ticked. The last steps are not taken for a part of a run.
        void Choose(AdviceCase c,List<Stretch> parts,List<Stretch> others,bool froze,bool tight) {
            var limits=new HashSet<string> { Limit };
            if(tight) limits.Add("memory");
            if(froze) limits.Add("stutter");
            var found=new List<AdviceItem>();
            foreach(var move in Data.GetProperty("moves").EnumerateArray()) {
                var wanted=Words(move.GetProperty("when").GetProperty("limits"));
                var of=parts;
                if(wanted.Contains("any") ? Optional : !limits.Overlaps(wanted)) {
                    of=others.Where(p=>wanted.Contains(p.Kind)).ToList();
                    if(of.Count==0 || move.GetProperty("lastStep").GetInt32()>1 || Text(move.GetProperty("gain"),"model")=="shown") continue;
                }
                if(!Fits(move,c) || !Timely(move,c,parts,froze || tight)) continue;
                var item=Item(move,c,of,of==parts ? "" : Names(of));
                if(item!=null) found.Add(item);
            }
            // Repairs that cost no picture, then the best value, then the last steps in their order.
            var picked=new List<AdviceItem>();
            foreach(var item in found.OrderBy(i=>i.Repair ? 0 : 1).ThenBy(i=>i.LastStep).ThenByDescending(i=>i.Score)) {
                if(picked.Any(i=>i.Group==item.Group)) continue;
                // Series S lowers the output itself; beside a lower resolution it would do so twice.
                if(item.id=="series-s" && picked.Any(i=>i.id=="output-down")) continue;
                // Two suggestions never give one setting two values.
                if(picked.Any(i=>i.Changes.Any(x=>item.Changes.Any(y=>x.Key==y.Key && x.To!=y.To)))) continue;
                picked.Add(item);
            }
            Items=picked.Take(Optional ? 1 : (int)Bound("maxSuggestions")).ToList();
        }

        static JsonElement Move(string id) { return Data.GetProperty("moves").EnumerateArray().First(m=>m.GetProperty("id").GetString()==id); }
        static string Switch(AdviceCase c,string name) { string v; return c.Result.switches.TryGetValue(name,out v) ? v.Trim() : ""; }
        static bool OwnUpscaler(AdviceCase c) { return c.Used.Upscaler=="off" || c.Result.upscaler.Contains("own",StringComparison.OrdinalIgnoreCase); }
        /// Whether the game drew at the share of the output the profile asks for: the in-game menu
        /// can have changed it, and then a step from the profile's value is not the step meant.
        static bool ScaleKnown(AdviceCase c) {
            if(c.Used.Upscaler=="off" || c.Result.upscaler.Length==0) return true;
            var m=Regex.Match(c.Result.upscaler,@"(\d+(?:\.\d+)?)\s*%");
            return m.Success ? Math.Abs(Double.Parse(m.Groups[1].Value,CultureInfo.InvariantCulture)-Double.Parse(Install.Scale(c.Used.Quality),CultureInfo.InvariantCulture)*100)<1.6 : !OwnUpscaler(c);
        }
        static (double W,double H)? Size(string output) {
            var m=Regex.Match(output ?? "",@"^(\d{3,5})x(\d{3,5})$");
            return m.Success ? (Double.Parse(m.Groups[1].Value),Double.Parse(m.Groups[2].Value)) : ((double,double)?)null;
        }
        static double? Pixels(string output) { var s=Size(output); return s==null ? (double?)null : s.Value.W*s.Value.H; }
        static string OutputAsked(Profile p) { return p.Resolution=="Profile default" ? (p.Console=="series-s" ? "1920x1080" : "2560x1440") : p.Resolution; }

        /// `from` and `needs`: the settings now, and what the card can do. A condition this launcher
        /// does not know keeps the change out.
        static bool Fits(JsonElement move,AdviceCase c) {
            JsonElement from=move.GetProperty("from"), needs=move.GetProperty("needs");
            if(from.EnumerateObject().Any(x=>!KnownFrom.Contains(x.Name)) || needs.EnumerateObject().Any(x=>!KnownNeeds.Contains(x.Name))) return false;
            var p=c.Used; var pc=c.Pc; var r=c.Result;
            string field=Text(from,"field"), name=Text(from,"switch"), now=field.Length==0 ? null : AdviceChange.Get(p,field);
            if(field.Length>0) {
                // A step from the factor that ran, not from the one that was chosen. A higher one than
                // chosen was set in the game's own menu.
                if(field=="FrameGen" && now!="off") { if(Made(c)<2 || String.CompareOrdinal(Made(c)+"x",now)>0) return false; now=Made(c)+"x"; }
                if(Part(from,"is") is JsonElement values && !Words(values).Contains(now)) return false;
                if(field=="Quality" && !ScaleKnown(c)) return false;
                if((field=="RayTracing" || field=="RayReconstruction") && r.rayTracing=="off") return false;
                if(field=="RayReconstruction" && !(p.RayTracing && p.Upscaler=="dlss")) return false;
                if(Part(from,"automaticIdle")!=null && now=="Automatic" && !AutomaticIdle(c)) return false;
            }
            if(name.Length>0) {
                string had=Switch(c,name), own; p.Advanced.TryGetValue(name,out own);
                if(Part(from,"is") is JsonElement one && !Words(one).Contains(had,StringComparer.OrdinalIgnoreCase)) return false;
                if(Part(from,"isNot") is JsonElement not && Words(not).Contains(had,StringComparer.OrdinalIgnoreCase)) return false;
                // Set for the whole of Windows: nothing in the profile would take it away.
                if(had.Length>0 && String.IsNullOrWhiteSpace(own) && !String.IsNullOrWhiteSpace(c.Windows(name))) return false;
                // The game's own settings file has a say in this one.
                if(name=="LARP_TEXTURE_DETAIL" && !new[]{ "","full","default","0" }.Contains(c.TextureDetail,StringComparer.OrdinalIgnoreCase)) return false;
            }
            int number;
            if(Part(from,"aboveAutomatic")!=null && !(AutomaticStream(c) is double automatic && Int32.TryParse(now,out number) && number-automatic>=100)) return false;
            // Only where the game drew at the size the launcher asked for: another one was chosen elsewhere.
            if(Part(from,"output") is JsonElement sizes && (r.output!=OutputAsked(p) || !Words(sizes).Contains(r.output))) return false;
            if(Part(from,"resolvedPreset") is JsonElement presets) {
                if(!Words(presets).Contains(Preset(c)) || !ScaleKnown(c)) return false;
                if(!Words(from.GetProperty("quality")).Contains(p.Quality) && !Words(from.GetProperty("orSeries")).Any(s=>pc.Card.StartsWith(s,StringComparison.Ordinal))) return false;
            }
            if(Part(from,"shownOverRefresh") is JsonElement over) {
                var shown=r.zones.Where(z=>z.shown!=null).Select(z=>z.shown.Value).ToList();
                if(pc.Hz<=0 || shown.Count==0 || shown.Min()<=pc.Hz*over.GetDouble()) return false;
            }

            if(Part(needs,"maxCardMiB") is JsonElement most && !(pc.MiB>0 && pc.MiB<=most.GetInt32())) return false;
            if(Part(needs,"minCardMiB") is JsonElement least && pc.MiB<least.GetInt32()) return false;
            if(Part(needs,"vendor") is JsonElement makers && !Words(makers).Contains(pc.Maker)) return false;
            if(Part(needs,"rtx")!=null && !pc.Rtx) return false;
            if(Part(needs,"upscaler") is JsonElement which && !(Words(which).Contains(p.Upscaler) && !OwnUpscaler(c))) return false;
            if(Part(needs,"upscalerOn")!=null && OwnUpscaler(c)) return false;
            if(Part(needs,"rayReconstruction") is JsonElement rr && p.RayReconstruction!=rr.GetBoolean()) return false;
            if(Part(needs,"generator")!=null && GeneratorFor(c)==null) return false;
            return true;
        }
        /// The profile's own generator where this card and its files allow it, else one that they do.
        static string GeneratorFor(AdviceCase c) {
            if(c.Pc.Card.Length==0) return null;
            bool dlss=c.Pc.DlssGeneration && c.DlssGeneration, fsr=c.Pc.RayTracing && c.FsrGeneration;
            switch(c.Used.Generator) {
                case "dlss": if(dlss) return "dlss"; break;
                case "fsr": if(fsr) return "fsr"; break;
                case "mvfg": return "mvfg";
            }
            return dlss ? "dlss" : fsr ? "fsr" : null;
        }
        /// `when`: the run's own figures.
        static bool Timely(JsonElement move,AdviceCase c,List<Stretch> parts,bool unsteady) {
            var when=move.GetProperty("when");
            if(when.EnumerateObject().Any(x=>!KnownWhen.Contains(x.Name))) return false;
            double slowest=parts.Min(p=>p.Fps);
            if(Part(when,"slowestFpsUnder") is JsonElement under && slowest>=under.GetDouble()) return false;
            if(Part(when,"slowestFpsFrom") is JsonElement from && slowest<from.GetDouble()) return false;
            if(Part(when,"notStutter")!=null && unsteady) return false;
            if(Part(when,"roomToShow")!=null) {
                // Two pictures for each frame: over the limit on pictures shown they would slow the game
                // down, and over the screen's rate nobody sees them.
                double twice=2*parts.Max(p=>p.Fps);
                if(ShownCap(c)<twice || c.Pc.Hz>0 && c.Pc.Hz<twice || c.Pc.Hz<=0 && AutoCap(c)) return false;
            }
            if(Part(when,"memory")!=null && !parts.All(p=>p.FreeMb!=null && (p.FreeMb-GenerationMb)/p.Zone.budget>=Bound("memoryTightShare"))) return false;
            if(Part(when,"onlyAfter") is JsonElement first) {
                if(Words(first).Any(id=>Fits(Move(id),c))) return false;
                // Used up, and not only out of reach: a size without a smaller one in the list can be large.
                if(!(Pixels(c.Result.output)<=2.8e6) || !ScaleKnown(c) || !OwnUpscaler(c) && !c.Used.Quality.EndsWith("performance",StringComparison.Ordinal)) return false;
            }
            return true;
        }

        /// Whether "Automatic" of "Lower texture detail when VRAM is full" does nothing on this card, by the
        /// runtime's own rule (cardmem.rs, effective_pressure and low_vram): it works on NVIDIA cards of up
        /// to 8 GB, and on those with a budget under 16 GB. Not known for a card that is not known.
        static bool AutomaticIdle(AdviceCase c) {
            return c.Pc.Maker.Length>0 && (c.Pc.Maker!="NVIDIA" || c.Pc.MiB>8192 && c.Result.zones.Max(z=>z.budget)>=16384);
        }
        /// What "Automatic" is for the stream budget on this card, in MB, by the runtime's own rule
        /// (pager.rs, auto_category_target and features_room). Null from 14 GB up: no target there.
        static double? AutomaticStream(AdviceCase c) {
            int card=c.Pc.MiB; if(card<=0 || card>=14336) return null;
            double most=Math.Min(card,c.Result.zones.Max(z=>z.budget) ?? card), own=card<10240 ? most/3 : most*0.28;
            double room=(c.Used.RayReconstruction ? 384 : 0)+(c.Used.FrameGen=="off" ? 0 : 384);
            return Math.Max(own-room,Math.Min(1536,own));
        }

        /// The value a change goes to; "" where there is none.
        static string Next(JsonElement how,string now,string output) {
            if(Part(how,"steps") is JsonElement steps) return Text(steps,output);
            var order=Words(how.GetProperty("order")); int at=Array.IndexOf(order,now), to=at+how.GetProperty("step").GetInt32();
            return at<0 || to<0 || to>=order.Length ? "" : order[to];
        }

        static AdviceItem Item(JsonElement move,AdviceCase c,List<Stretch> parts,string only) {
            var p=c.Used; var r=c.Result; var gain=move.GetProperty("gain");
            var item=new AdviceItem { id=Text(move,"id"), Group=Text(move,"group"), Picture=move.GetProperty("pictureCost").GetInt32(), LastStep=move.GetProperty("lastStep").GetInt32(),
                why=Text(move,"why"), cost=Text(move,"pictureText"), Only=only };
            foreach(var set in move.GetProperty("set").EnumerateObject()) {
                string now=AdviceChange.Get(p,set.Name), then=set.Value.ValueKind==JsonValueKind.Object ? Next(set.Value,set.Name=="FrameGen" ? Made(c)+"x" : now,r.output) : Word(set.Value);
                if(then=="") return null;
                // An entry goes only if it is the one the run was given.
                if(then==null && (now==null || !now.Trim().Equals(Switch(c,set.Name.Substring(set.Name.IndexOf('.')+1)),StringComparison.OrdinalIgnoreCase))) continue;
                if(then!=now) item.Changes.Add(new AdviceChange { Key=set.Name, From=now, To=then });
            }
            if(item.Changes.Count==0) return null;
            var main=item.Changes[0];
            item.setting=main.Setting; item.now=main.Shown(main.Key=="Resolution" ? r.output : main.From); item.then=main.Shown(main.To);
            if(item.id=="generation-lower") item.now=Made(c)+"x";
            if(item.id=="generation-on") {
                string generator=GeneratorFor(c);
                item.then+=" ("+generator.ToUpperInvariant()+")";
                if(generator!=p.Generator) item.Changes.Add(new AdviceChange { Key="Generator", From=p.Generator, To=generator });
            }

            string model=Text(gain,"model");
            bool better=Text(move,"direction")!="faster", same=c.Pc.Card==TestedCard, flown=Text(gain,"basis")=="measured";
            // Without a figure of NVIDIA's for the card there is none from us.
            if(model=="perOutputMpx" && CardFactor(c.Pc)==null) model="none";
            // Worked out from the flights, not flown: "Estimated", on the card of the flights too.
            bool reckoned=model=="pixelShare" || model=="perOutputMpx" || model=="presetTable" || model=="frameShare";
            // "Use more VRAM" was flown on a 12 GB card only.
            bool untried=item.id=="reserve-back" && c.Pc.MiB>14335;
            if(reckoned) {
                // The card's time saved in each part, times what of it reaches the frame there.
                double low=0, high=0;
                foreach(var part in parts) {
                    double a=Number(gain,"low"), b=Number(gain,"high");
                    if(model=="frameShare") { a*=part.Ms; b*=part.Ms; }
                    else {
                        var saved=Saved(model,item,c,part);
                        if(saved==null) return null;
                        a*=saved.Value; b*=saved.Value; if(a>b) (a,b)=(b,a);
                        double takenBack=PresetAfter(item,c); a-=takenBack; b-=takenBack;
                        double widen=!same && flown ? Number(Data,"otherCardWiden") : 0;
                        a*=better ? 1+widen : 1-widen;
                        // By card the high end is close to NVIDIA's own figure for it already.
                        if(model!="perOutputMpx") b*=better ? 1-widen : 1+widen;
                        var pass=part.Waits==null ? (JsonElement?)null : Data.GetProperty("passthrough").EnumerateArray().First(x=>part.Waits>=Number(x,"emptyFrom") && part.Waits<Number(x,"emptyTo"));
                        double least=pass==null ? 0 : Number(pass.Value,"low"), most=pass==null ? 0 : Number(pass.Value,"high");
                        a*=better ? most : least; b*=better ? least : most;
                    }
                    low+=a/parts.Count; high+=b/parts.Count;
                    item.Low+=(1000/(part.Ms-a)-part.Fps)/parts.Count; item.High+=(1000/(part.Ms-b)-part.Fps)/parts.Count;
                }
                double middle=(low+high)/2;
                if(!better && item.Picture>0 && middle<Bound("minGainMs")) return null;
                item.Score=middle*Number(Data.GetProperty("confidence"),Text(move,"confidence"));
            }
            item.Score-=Number(Data.GetProperty("pictureCostPenaltyMs"),Math.Max(0,item.Picture).ToString(CultureInfo.InvariantCulture));
            item.Repair=item.Picture<=0 && item.LastStep==0 && !better;
            // The last steps cost the most picture; others were never tried, or help only in a part of
            // the run. All of these are offered, but the player ticks them.
            item.ticked=item.LastStep==0 && only.Length==0 && !untried && !(Part(move,"ticked") is JsonElement tick && !tick.GetBoolean());
            item.effect=Effect(item,model,gain,better,c,untried);
            item.basis=untried ? "Never measured on a card of this size" : model=="none" ? "Never measured" : item.id=="defer-off" ? "Seen in our own runs" : flown && same && !reckoned ? "Measured on an "+TestedCard
                : flown ? "Estimated from runs on an "+TestedCard : "Estimated";
            Explain(item,c,parts);
            return item;
        }

        /// What a model's low and high are multiplied by, for one part: milliseconds of the card, or
        /// millions of pixels.
        static double? Saved(string model,AdviceItem item,AdviceCase c,Stretch part) {
            var pixels=Pixels(c.Result.output);
            if(pixels==null) return null;
            if(model=="perOutputMpx") return pixels/1e6*CardFactor(c.Pc).Value;
            if(model=="presetTable") return PresetMs(c.Pc,Preset(c),pixels.Value)-PresetMs(c.Pc,"K",pixels.Value);
            return part.Ms*(1-(part.Waits ?? 0))*Fewer(item.Changes[0],pixels.Value);
        }
        /// The share of the pixels a change of quality or resolution takes away; below 0 it adds some.
        static double? Fewer(AdviceChange change,double pixels) {
            if(change.Key=="Resolution") return 1-Pixels(change.To)/pixels;
            var scale=Data.GetProperty("qualityScale"); double was=Number(scale,change.From), will=Number(scale,change.To);
            return 1-will*will/(was*was);
        }
        static string Preset(AdviceCase c) { string set=Switch(c,"LARP_DLSS_PRESET").ToUpperInvariant(); return set.Length==0 ? "M" : set; }
        /// A profile whose preset follows the upscaling quality ("Automatic") gets a heavier model at
        /// Performance: K up to Balanced, then M. That takes some of the gain back.
        static double PresetAfter(AdviceItem item,AdviceCase c) {
            var change=item.Changes[0]; var pixels=Pixels(c.Result.output);
            if(change.Key!="Quality" || c.Used.Upscaler!="dlss" || c.Used.RayReconstruction || !"Automatic".Equals(c.Used.DlssPreset,StringComparison.OrdinalIgnoreCase)) return 0;
            Func<string,double> cost=quality=>PresetMs(c.Pc,quality=="performance" ? "M" : quality=="ultra performance" ? "L" : "K",pixels.Value) ?? 0;
            return cost(change.To)-cost(change.From);
        }
        /// NVIDIA's own time for a DLSS model on this card. A card that is not listed goes by the
        /// next slower one of its series, else by the slowest listed, which is then the least it takes.
        internal static double? PresetMs(AdvicePc pc,string preset,double pixels) {
            var table=Data.GetProperty("official").GetProperty("superResolutionMs");
            JsonElement card;
            if(!table.TryGetProperty(pc.Card,out card)) {
                if(!pc.Rtx || pc.Card.Length<6) return null;
                var series=table.EnumerateObject().Where(x=>x.Name.StartsWith(pc.Card.Substring(0,6),StringComparison.Ordinal))
                    .Select(x=>(Times:x.Value,Score:ScoreOf(x.Name))).OrderBy(x=>x.Score).ToList();
                if(series.Count==0) return null;
                card=series.Where(x=>x.Score<=pc.Score).Append(series[0]).OrderByDescending(x=>x.Score).First().Times;
            }
            return Part(card,preset) is JsonElement times ? Number(times,pixels>6e6 ? "3840x2160" : pixels>2.9e6 ? "2560x1440" : "1920x1080") : (double?)null;
        }
        /// How long Ray Reconstruction takes on this card, against the card of the flights. NVIDIA lists
        /// it for five cards; for the others in its table of DLSS models it goes by model M, which takes
        /// 0.48 to 0.49 of it on the four that are listed with both. A card in neither goes by the next
        /// slower one of its series. Null without one: "up to" would then be too little.
        internal static double? CardFactor(AdvicePc pc) {
            var official=Data.GetProperty("official"); var listed=official.GetProperty("rayReconstructionMs1440p"); var models=official.GetProperty("superResolutionMs");
            Func<string,double> of=card=>Part(listed,card) is JsonElement own ? own.GetDouble()/Number(listed,TestedCard)
                : Number(models.GetProperty(card).GetProperty("M"),"2560x1440")/Number(models.GetProperty(TestedCard).GetProperty("M"),"2560x1440");
            var known=listed.EnumerateObject().Concat(models.EnumerateObject()).Select(x=>x.Name).Distinct().ToList();
            if(known.Contains(pc.Card)) return of(pc.Card);
            if(!pc.Rtx || pc.Card.Length<6) return null;
            string next=known.Where(x=>x.StartsWith(pc.Card.Substring(0,6),StringComparison.Ordinal) && ScoreOf(x)<=pc.Score).OrderByDescending(ScoreOf).FirstOrDefault();
            return next==null ? (double?)null : of(next);
        }
        static int ScoreOf(string card) { return HardwareAdvisor.Classify(card,8192,false,0,"",8,16,1920,1080,60,false).GpuScore; }

        /// A careful range: rounded outward, and "up to" where the low end is nothing.
        internal static string Range(double low,double high,string more) {
            int a=(int)Math.Floor(low+0.05), b=(int)Math.Ceiling(high-0.05);
            if(b<1) return "Less than 1 "+more+" frame a second";
            string frames=more+(b==1 ? " frame" : " frames")+" a second";
            return a<1 ? "Up to "+b+" "+frames : a==b ? "About "+a+" "+frames : a+" to "+b+" "+frames;
        }
        static string Effect(AdviceItem item,string model,JsonElement gain,bool better,AdviceCase c,bool untried) {
            string there=item.Only.Length==0 ? "" : " in "+item.Only;
            switch(model) {
                case "stutter": return (untried ? "May make the long freezes rarer or end them." : item.id=="reserve-back" ? "Should end the long freezes." : item.id=="defer-off" ? "Less stutter." : "Should make freezes shorter or rarer.")+" Not more frames a second.";
                case "memory": return item.id=="stream-auto" ? "Frees up to "+N((Double.Parse(item.Changes[0].From,CultureInfo.InvariantCulture)-AutomaticStream(c).Value)/1024)+" GB of card memory, which should mean fewer freezes." : "Leaves more card memory free, which should mean fewer freezes. How much is not known.";
                case "shown": return item.id=="generation-on" ? "About "+N(Number(gain,"low"))+" to "+N(Number(gain,"high"))+" times as many pictures"+(c.Pc.Hz>0 ? " on screen" : ", if your screen can show them")+". The game itself does not run faster." : "The same speed, with fewer made-up pictures in between.";
                case "none": return better ? "A better picture. What it costs is not known." : "Should be faster"+there+". How much is not known.";
                default: return (better ? Range(-item.High,-item.Low,"fewer") : Range(item.Low,item.High,"more"))+there+".";
            }
        }
        /// Why on this PC: the card, its memory and the run's own figures.
        static void Explain(AdviceItem item,AdviceCase c,List<Stretch> parts) {
            var pc=c.Pc; string card=pc.Card.Length>0 ? pc.Card : "graphics card", there=item.Only.Length==0 ? "" : " in "+item.Only, your=(there.Length==0 ? "Your " : "In "+item.Only+" your ")+card;
            switch(item.id) {
                case "reserve-back": item.why="Your "+card+" has "+pc.Gigabytes+", and "+(parts.Min(p=>p.Free) is double free ? "only "+Percent(free)+" of what the game may use was left. This setting" : "this setting")+" leaves very little room. "+(pc.MiB>14335 ? "On a 12 GB card it brought long freezes. On a card of your size we have not tested it." : "In our tests 15 of 16 runs with it froze, and none of 18 without."); break;
                case "scale-down": item.why=your+" was busy for most of each frame. This gives it "+N(Fewer(item.Changes[0],1).Value*100,"0")+" % fewer pixels to draw."; break;
                case "scale-up": item.why="Your "+card+" waited at least "+Percent(parts.Min(p=>p.Waits ?? 0))+" of the time in every part of the run, so it can draw a finer picture."; break;
                case "preset-k": item.why="By NVIDIA's figures, model K takes less of an "+card+"'s time than model "+Preset(c)+", which you use now."; break;
                case "rr-off": item.why="It is one of the heaviest single steps on your "+card+", which was busy for most of each frame"+there+"."; break;
                case "output-down": item.why=your+" was the limit, and almost every step of a frame costs less with fewer pixels."; break;
                case "texture-detail-down": item.why="Your "+card+" has "+pc.Gigabytes+", which is little for this game, and it was almost full."; break;
                case "series-s":
                    item.why="Our setup guide advises Series S for cards with up to 10 GB. Your "+card+" has "+pc.Gigabytes+".";
                    item.cost=c.Used.Resolution=="Profile default" ? "A lower output resolution (1920 × 1080) and less detailed textures." : "Less detailed textures. The output resolution stays as you set it.";
                    break;
                case "stream-auto": item.why="Automatic goes by your card's "+pc.Gigabytes+" and leaves room for Ray Reconstruction and frame generation."; break;
                case "generation-lower": item.why="More pictures were made than your "+pc.Hz+" Hz screen can show."+(item.now==c.Used.FrameGen ? "" : " The run had "+item.now+", not the "+c.Used.FrameGen+" you chose: the frame-rate limit or the F10 menu lowered it."); break;
                case "brake-on": if(item.Changes[0].From=="Automatic") item.why="On your "+card+" Automatic does nothing, so nothing lowers textures when the card's memory runs out."; break;
                case "generation-on": item.why="It shows more pictures also when the processor side is the limit. Best when the game itself makes 60 or more; between 30 and 60 smears are easier to see."; break;
                case "rt-off": item.why="The last step. The picture is already drawn as small as we would suggest, and the slowest part still ran at only "+N(parts.Min(p=>p.Fps))+" frames a second."; break;
            }
        }
    }
}
