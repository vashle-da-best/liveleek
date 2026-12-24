using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text.Json;
using System.Text.RegularExpressions;
using System.Threading;
using System.Windows.Forms;
using LiveleekHardware;

namespace Liveleek {
    /// The advice after a benchmark (1.3.58): made-up PCs and runs with the advice they should get,
    /// and, through the page's own requests, what the buttons do. No game and no real PC is asked.
    internal static class AdviceTests {
        static void Require(bool condition,string message) { if(!condition) throw new Exception("Advice: "+message); }

        // ---- made-up PCs and runs ----------------------------------------------------------------

        internal static HardwareSnapshot Pc(string card,int mib,int threads=16,int hz=144) { return HardwareAdvisor.Classify(card,mib,true,mib,"Test CPU",threads,32,2560,1440,hz,true); }
        /// One part of a run: `waits` and `free` are shares, null where nothing was measured.
        internal static BenchmarkRun.Zone Zone(string name,double fps,double? waits,double? free,double budget,double worst=70,double over100=0,double? shown=null) {
            double ms=1000/fps;
            return new BenchmarkRun.Zone { name=name, completed=true, fps=fps, low1=fps*0.8, frames=3000, median=ms, worst=worst, within33=ms>33.3 ? 20 : 98, over100=over100,
                empty=waits*ms, memory=free==null ? null : budget*(1-free), budget=free==null ? null : budget, shown=shown };
        }
        static string Drawn(Profile p) { return p.Upscaler=="off" ? "the game's own" : p.Upscaler+", "+Math.Round(Double.Parse(Install.Scale(p.Quality),CultureInfo.InvariantCulture)*100)+"% of the output"; }
        static string Made(Profile p) { return p.FrameGen=="off" ? "off" : p.Generator+" "+p.FrameGen; }
        internal static AdviceCase Case(Profile p,HardwareSnapshot hw,string output,params BenchmarkRun.Zone[] zones) {
            var r=new BenchmarkRun.Result { id="t", finished=true, version="1.3.58", output=output, rayTracing=p.RayTracing ? "on" : "off", upscaler=Drawn(p), frameGeneration=Made(p) };
            r.zones.AddRange(zones);
            // As Settings hands them to the runtime.
            if(!String.IsNullOrEmpty(p.DlssPreset)) r.switches["LARP_DLSS_PRESET"]=p.DlssPreset;
            if(p.SmallVramMargin) r.switches["LARP_VRAM_MARGIN_MB"]="small";
            foreach(var v in p.Advanced) r.switches[v.Key]=v.Value;
            return new AdviceCase { Result=r, Used=p, Pc=AdvicePc.From(hw,true), DlssGeneration=true, FsrGeneration=true, Windows=_=>null };
        }
        internal static Profile Player(Action<Profile> set=null) {
            var p=new Profile { Console="series-x", RayTracing=true, Resolution="2560x1440", Upscaler="dlss", Quality="quality", FrameGen="off", Generator="dlss", DlssPreset="K", RayReconstruction=false,
                TexturePressure=true, SmallVramMargin=false, DiagnosticMode=false, StreamBudget="Automatic", CardBudget="Automatic" };
            set?.Invoke(p); return p;
        }
        static AdviceCase Changed(AdviceCase c,Action<AdviceCase> how) { how(c); return c; }
        static string Ids(Advice a) { return String.Join(" ",a.Items.Select(i=>i.id)); }

        const string R2060="NVIDIA GeForce RTX 2060", R3070="NVIDIA GeForce RTX 3070", R5070="NVIDIA GeForce RTX 5070", R4090="NVIDIA GeForce RTX 4090",
            Rx9070="AMD Radeon RX 9070", Rx7900="AMD Radeon RX 7900 XTX", Arc="Intel(R) Arc(TM) B580 Graphics";

        static void Expect(string what,AdviceCase c,string limit,string ids,params string[] said) {
            var a=Advice.Make(c); string got=a.Limit+": "+Ids(a);
            Require(got==limit+": "+ids,what+": "+got+" instead of "+limit+": "+ids+" ("+a.Said+")");
            Whole(what,a,c);
            string all=a.Said+" "+a.Note+" "+String.Join(" ",a.Items.Select(i=>i.why+" "+i.effect+" "+i.basis+" "+i.cost));
            foreach(string word in said) Require(all.Contains(word),what+" does not say \""+word+"\": "+all);
        }

        internal static void Rules() {
            Require(HardwareAdvisor.PlainName("Intel(R) Arc(TM)  B580 Graphics")=="Intel Arc B580 Graphics" && HardwareAdvisor.PlainName(null)=="","a card's plain name");
            Require(AdvicePc.From(Pc("NVIDIA GeForce RTX 5070 Ti",16303),true).Card=="RTX 5070 Ti" && AdvicePc.From(Pc("AMD Radeon RX 9070 XT",16304),true).Card=="RX 9070 XT" && AdvicePc.From(Pc("Something else",8192),true).Card=="","cards by name");
            Limits(); Changes(); Careful(); Doubtful(); Many(); Comparisons();

            // The data itself, and what counts as the same settings.
            foreach(var row in Advice.Data.GetProperty("moves").EnumerateArray()) foreach(var set in row.GetProperty("set").EnumerateObject()) AdviceChange.Get(new Profile(),set.Name);
            var one=Player(p=>p.Advanced["LARP_TEXTURE_DETAIL"]="1"); string print=Advice.PrintOf(one,"");
            one.Game="elsewhere"; one.Advanced[Launcher.NameKey]="Lucia"; Require(Advice.PrintOf(one,"")==print,"a folder or the player's name counts as a setting"); Require(Advice.PrintOf(one,"x")!=print,"the game's own settings do not count");
            one.Advanced["LIVELEEK_TEXTURE_PRESSURE"]="auto"; Require(Advice.PrintOf(one,"")!=print,"the texture setting's Automatic does not count"); one.Advanced.Remove("LIVELEEK_TEXTURE_PRESSURE");
            one.Advanced["LARP_TEXTURE_DETAIL"]="2"; Require(Advice.PrintOf(one,"")!=print,"a changed variable does not count as a setting");
            Require(Advice.Range(0.2,0.6,"more")=="Up to 1 more frame a second" && Advice.Range(2.6,5.2,"more")=="2 to 6 more frames a second" && Advice.Range(-0.5,0.02,"more")=="Less than 1 more frame a second","careful ranges: "+Advice.Range(2.6,5.2,"more"));
        }

        /// How the run went, and what held it back.
        static void Limits() {
            Expect("a good run",Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Downtown",48,0.12,0.2,11000)),"good","","went well","Your settings suit this PC.");
            Expect("time to spare",Case(Player(p=>p.Quality="performance"),Pc(R4090,24564),"2560x1440",Zone("Downtown",70,0.35,0.5,23000),Zone("Port",75,0.4,0.5,23000)),"headroom","scale-up","if you want one");
            Expect("time to spare at the best picture",Case(Player(p=>p.Quality="native"),Pc(R4090,24564),"2560x1440",Zone("Downtown",70,0.35,0.5,23000)),"headroom","","Your settings suit this PC.");
            Expect("time to spare, but one part full",Case(Player(p=>p.Quality="performance"),Pc(R4090,24564),"2560x1440",Zone("Downtown",70,0.35,0.5,23000),Zone("Port",75,0.4,0.05,23000)),"good","");
            Expect("the card",Case(Player(),Pc(R3070,8192),"1920x1080",Zone("Downtown",24,0.03,0.12,7000)),"card","scale-down series-s","graphics card was the limit","Estimated");
            foreach(int threads in new[]{ 8,12,16,32 })
                Expect("the processor, "+threads+" threads",Case(Player(p=>{ p.Quality="native"; p.RayReconstruction=true; }),Pc(R5070,12282,threads),"3440x1440",Zone("Fast drive",24,0.3,0.12,11000)),"processor","","graphics card was not the reason","would not help");
            Expect("the slowest part decides",Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Fast drive",20,0.3,0.2,11000),Zone("Downtown",28.5,0.02,0.2,11000)),"processor","scale-down","in Fast drive");
            Expect("no card times",Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Downtown",22,null,null,0)),"unknown","","do not show what held it back");
            Expect("stutter without a reason",Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Downtown",50,0.1,0.2,11000,900)),"stutter","","0.9 s","do not show why");
            Expect("on time at a limit of 30",Changed(Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Downtown",29.9,0.5,0.3,11000)),c=>c.Result.cap=30),"headroom","","went well");
            Expect("held by the game's limit",Changed(Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Downtown",24,0.5,0.3,11000)),c=>c.Result.cap=24),"cap","","frame-rate limit","Title frame cap");
            // The reason given is that of the part named, and a part that is slower for another reason has its own.
            var three=Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Downtown",26,0.02,0.2,11000),Zone("Island road",26,0.02,0.2,11000),Zone("Swamp",26.5,0.02,0.2,11000),Zone("Fast drive",22,0.3,0.2,11000));
            Expect("the limit of most parts, and a slower part with another",three,"card","scale-down","slow in Downtown (26 frames a second), and your graphics card was the limit","The slowest part was Fast drive (22 frames a second), where the graphics card waited 30 % of the time for the processor side.");
            Require(Advice.Make(three).Figures.StartsWith("That part (Downtown): 26 frames",StringComparison.Ordinal) && !Advice.Make(Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Downtown",24,0.02,0.2,11000))).Said.Contains("slowest part was"),"the figures are of another part: "+Advice.Make(three).Figures);
            Expect("memory full in a fast part",Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Downtown",25,0.02,0.2,11000),Zone("Port",50,0.15,0.02,11000)),"card","scale-down","In Port your graphics card's memory was nearly full.");
            Expect("a freeze in another part",Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Downtown",25,0.02,0.2,11000),Zone("Port",50,0.15,0.2,11000,900)),"card","scale-down","froze for up to 0.9 s in Port, and your graphics card");
            // Frames that came late under a limit that most of them reached: not the limit's doing. And not "slow".
            var late=Zone("Downtown",50,0.05,0.2,11000); late.median=16.7; late.within33=80.4; var stutters=Case(Player(),Pc(R5070,12282),"2560x1440",late); stutters.Result.cap=60; var said=Advice.Make(stutters);
            Require(said.Limit=="card" && said.Said.StartsWith("The run was uneven in Downtown (50 frames a second, but 20 % of the frames came late), and your graphics card",StringComparison.Ordinal) && said.Figures.Contains("steady 30: 80 %"),"late frames under a limit of 60: "+said.Limit+": "+said.Said+" "+said.Figures);
            late.within33=99.96; late.fps=20; late.median=50; Require(Advice.Make(stutters).Figures.Contains("steady 30: 99 %"),"nearly all frames in time is told as all of them");
            // The limit on pictures shown where no pictures are made up.
            var plain=Zone("Downtown",31,0.3,0.2,11000); plain.within33=80; string there=Advice.Make(Case(Player(p=>p.Advanced["LARP_FRAME_CAP"]="31.5"),Pc(R5070,12282),"2560x1440",plain)).Note;
            Require(there=="A higher frame-rate limit (Settings, Launch) lets the game run faster.","a limit without frame generation: "+there);
            // 60 pictures shown at 4x leave the game 15: that is not the processor.
            Expect("held by the limit on pictures shown",Case(Player(p=>{ p.FrameGen="4x"; p.Advanced["LARP_FRAME_CAP"]="60"; }),Pc(R5070,12282),"2560x1440",Zone("Downtown",15,0.7,0.3,11000,90,0,60)),"cap","","15 frames a second","The frame-rate limit (Settings, Launch)");
            Expect("held under the screen's rate",Case(Player(p=>{ p.FrameGen="3x"; p.Advanced["LARP_FRAME_CAP"]="auto"; }),Pc(R5070,12282,16,60),"2560x1440",Zone("Downtown",19.6,0.6,0.3,11000,90,0,59)),"cap","");
        }

        /// Each change, on the PCs it is meant for and beside those it is not.
        static void Changes() {
            Expect("small reserve, freezes",Case(Player(p=>p.SmallVramMargin=true),Pc(R5070,12282),"3440x1440",Zone("Fast drive",45,0.15,0.01,11000,1450,12)),"memory","reserve-back","froze for up to 1.45 s","memory was left","15 of 16");
            Expect("the same with 16 GB",Case(Player(p=>p.SmallVramMargin=true),Pc(Rx9070,16304),"3440x1440",Zone("Fast drive",45,0.15,0.01,15000,1450,12)),"memory","reserve-back","a card of your size we have not tested it","Never measured on a card of this size");
            Expect("everything that eats memory",Case(Player(p=>{ p.SmallVramMargin=true; p.TexturePressure=false; p.StreamBudget="6000"; p.CardBudget="11500"; }),Pc(R3070,8192),"1920x1080",Zone("Fast drive",28,0.15,0.0,7000,1450,12)),"memory","reserve-back brake-on stream-auto texture-detail-down");
            Expect("6 GB, nothing wrong set",Case(Player(),Pc(R2060,6144),"1920x1080",Zone("Fast drive",36,0.15,0.02,5000,400,6)),"memory","texture-detail-down series-s");
            Expect("deferred lists",Case(Player(p=>p.Advanced["LARP_DEFER_LISTS"]="1"),Pc(R5070,12282),"2560x1440",Zone("Downtown",24,0.3,0.2,11000)),"processor","defer-off","known to cause stutter");
            Expect("diagnostic mode",Case(Player(p=>p.DiagnosticMode=true),Pc(R5070,12282),"2560x1440",Zone("Downtown",24,0.3,0.2,11000)),"processor","diagnostics-off");
            Expect("a heavy DLSS model on an RTX 30",Case(Player(p=>{ p.DlssPreset="L"; p.Quality="performance"; }),Pc("NVIDIA GeForce RTX 3080 Ti",12288),"1920x1080",Zone("Downtown",27,0.02,0.2,11000)),"card","preset-k","By NVIDIA's figures");
            Expect("Ray Reconstruction",Case(Player(p=>{ p.RayReconstruction=true; p.Quality="balanced"; }),Pc(R5070,12282),"3440x1440",Zone("Downtown",24,0.08,0.12,11000)),"card","scale-down rr-off","Estimated from runs on an RTX 5070","Ray tracing itself stays on");
            Expect("a smaller output",Case(Player(p=>{ p.Upscaler="fsr"; p.Quality="performance"; p.Resolution="3840x2160"; }),Pc(Rx9070,16304),"3840x2160",Zone("Downtown",22,0.02,0.3,15000)),"card","output-down");
            Expect("Series S, nothing left",Case(Player(p=>{ p.Console="series-s"; p.Quality="performance"; p.Resolution="1920x1080"; p.RayTracing=false; }),Pc(R2060,6144),"1920x1080",Zone("Downtown",22,0.02,0.3,5000)),"card","","No setting we know of helps here");
            Expect("ray tracing goes last",Case(Player(p=>{ p.Quality="performance"; p.Resolution="1920x1080"; p.Upscaler="fsr"; }),Pc(Arc,12216),"1920x1080",Zone("Downtown",17,0.02,0.3,11000)),"card","rt-off","last step","You lose real reflections");
            Expect("but not while something else is left",Case(Player(p=>{ p.Resolution="1920x1080"; p.Upscaler="fsr"; }),Pc(Arc,12216),"1920x1080",Zone("Downtown",17,0.02,0.3,11000)),"card","scale-down");
            Expect("nor at 22 frames a second",Case(Player(p=>{ p.Quality="performance"; p.Resolution="1920x1080"; p.Upscaler="fsr"; }),Pc(Arc,12216),"1920x1080",Zone("Downtown",22,0.02,0.3,11000)),"card","");
            Expect("more pictures than the screen shows",Case(Player(p=>p.FrameGen="4x"),Pc(R5070,12282,16,60),"2560x1440",Zone("Downtown",26,0.3,0.2,11000,70,0,104)),"processor","generation-lower","60 Hz");
            Expect("the same on a fast screen",Case(Player(p=>p.FrameGen="4x"),Pc(R5070,12282,16,144),"2560x1440",Zone("Downtown",26,0.3,0.2,11000,70,0,104)),"processor","");
            // A limit had lowered 6x to 3x already: the step goes from what ran, and Undo still brings the 6x back.
            AdviceCase Ran(string chosen,int made) { var c=Case(Player(p=>p.FrameGen=chosen),Pc(R5070,12282,16,60),"2560x1440",Zone("Downtown",26,0.3,0.2,11000,70,0,26*made)); c.Result.frameGeneration="DLSS "+made+"x"; return c; }
            Expect("fewer pictures than chosen",Ran("6x",3),"processor","generation-lower","had 3x, not the 6x you chose");
            var lower=Only(Ran("6x",3),"generation-lower"); Require(lower.now=="3x" && lower.then=="2x" && lower.Changes.Single().From=="6x" && lower.Changes.Single().To=="2x","a step down from what was chosen: "+lower.now+" to "+lower.then);
            Expect("more pictures than chosen, by the game's own menu",Ran("3x",5),"processor",""); Expect("only two were made",Ran("6x",2),"processor","");
            // "Automatic" of the texture setting does nothing on these cards (cardmem.rs, effective_pressure), and all there is to do on the others.
            foreach(var (card,mib,idle) in new[]{ (Rx9070,16304,true),("AMD Radeon RX 6600",8176,true),(Arc,12216,true),(R4090,24564,true),(R5070,12282,false),("NVIDIA GeForce RTX 5080",16303,false),(R3070,8192,false),("Some new card",16000,false) }) {
                var full=Case(Player(p=>p.TextureBrake="Automatic"),Pc(card,mib),"1920x1080",Zone("Fast drive",45,0.15,0.01,mib*0.92,1450,12)); var on=Only(full,"brake-on");
                Require((on!=null)==idle && (on==null || on.now=="Automatic" && on.then=="On" && on.why.Contains("Automatic does nothing")),"Automatic on "+card+": "+on?.now+" "+on?.why);
                if(on!=null) { var undone=full.Used; AdviceChange.Set(undone,on.Changes[0].Key,on.Changes[0].To); Require(undone.TextureBrake=="On","the texture setting is not switched on"); AdviceChange.Set(undone,on.Changes[0].Key,on.Changes[0].From); Require(undone.TextureBrake=="Automatic","Undo does not bring Automatic back"); }
            }
            var uneven=Zone("Fast drive",32,0.3,0.3,15000); uneven.within33=70;
            Expect("frame generation where the processor is the limit",Case(Player(),Pc(R5070,16384),"2560x1440",uneven),"processor","generation-on","The game itself does not run faster","Estimated");
            Expect("the same on AMD",Case(Player(p=>p.Upscaler="fsr"),Pc(Rx7900,24560),"2560x1440",uneven),"processor","generation-on");
            var made=Advice.Make(Case(Player(p=>p.Upscaler="fsr"),Pc(Rx7900,24560),"2560x1440",uneven)).Items[0];
            Require(made.then=="2x (FSR)" && made.Changes.Any(x=>x.Key=="Generator" && x.To=="fsr"),"an AMD card is not given FSR: "+made.then);
            Expect("frame generation without its files",Changed(Case(Player(p=>p.Upscaler="fsr"),Pc(Rx7900,24560),"2560x1440",uneven),c=>c.FsrGeneration=false),"processor","");
            Expect("textures back up",Case(Player(p=>{ p.Quality="native"; p.Advanced["LARP_TEXTURE_DETAIL"]="1 level down"; }),Pc(R4090,24564),"2560x1440",Zone("Downtown",70,0.35,0.5,23000)),"headroom","texture-detail-up");
        }

        static AdviceItem Only(AdviceCase c,string id) { return Advice.Make(c).Items.FirstOrDefault(i=>i.id==id); }

        /// What the review of the first version found: nothing promised that the PC cannot do, nothing
        /// that does nothing, and no guess called a measurement.
        static void Careful() {
            // Frame generation: twice the game's rate must fit under the limit on pictures shown and the screen.
            BenchmarkRun.Zone Uneven(double fps) { var z=Zone("Fast drive",fps,0.15,0.3,15000); z.within33=85; return z; }
            AdviceCase Twice(double fps,int hz,string cap,bool primary=true) {
                var c=Case(Player(p=>{ if(cap!=null) p.Advanced["LARP_FRAME_CAP"]=cap; }),Pc("NVIDIA GeForce RTX 5070 Ti",16303,16,hz),"2560x1440",Uneven(fps));
                if(!primary) c.Pc.Hz=0; return c;
            }
            foreach(var (fps,hz,cap) in new (double,int,string)[]{ (45,144,"60"),(45,60,null),(45,60,"auto"),(75,144,"auto"),(73,144,null) }) Require(Only(Twice(fps,hz,cap),"generation-on")==null,"frame generation at "+fps+" frames, "+hz+" Hz and a limit of "+cap);
            Require(Only(Twice(45,60,"auto",false),"generation-on")==null,"frame generation under a limit that goes by an unknown screen");
            foreach(var (fps,hz,cap) in new (double,int,string)[]{ (45,144,null),(45,144,"auto"),(45,144,"90"),(45,144,"off") }) {
                var on=Only(Twice(fps,hz,cap),"generation-on"); Require(on!=null && !on.ticked && on.basis=="Estimated","frame generation with room, limit "+cap);
            }
            Require(Only(Twice(45,60,null,false),"generation-on").effect.Contains("if your screen can show them"),"a promise for a screen that is not known");

            // A budget over what Windows gives does nothing, so taking it away does nothing either.
            Require(!Advice.Data.GetProperty("moves").EnumerateArray().Any(m=>m.GetProperty("set").TryGetProperty("CardBudget",out _)),"the card budget is still suggested");

            // Each part has its own limit: steps for the card are named for those parts, and go by them.
            var fast=Zone("Fast drive",20,0.3,0.2,11000);
            Func<Action<Profile>,AdviceCase> both=set=>Case(Player(set),Pc(R5070,12282),"2560x1440",fast,Zone("Downtown",25,0.02,0.2,11000),Zone("Island road",26,0,0.2,11000));
            Expect("one part by the processor, two by the card",both(null),"processor","scale-down","Fast drive faster, a lower picture quality included","In Downtown and Island road your graphics card held the game back.","In Downtown and Island road your RTX 5070 was busy","frames a second in Downtown and Island road.");
            var split=Only(both(null),"scale-down"); var alone=Only(Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Downtown",25,0.02,0.2,11000),Zone("Island road",26,0,0.2,11000)),"scale-down");
            Require(!split.ticked && split.High==alone.High && split.Low==alone.Low && alone.ticked,"the gain is not that of the parts it is for: "+split.High+", "+alone.High);
            Expect("with another repair too",both(p=>p.DiagnosticMode=true),"processor","diagnostics-off scale-down","would not help in Fast drive");
            Expect("and nothing left for the card",both(p=>{ p.Quality="performance"; p.Resolution="Profile default"; p.Upscaler="off"; p.RayTracing=false; p.Console="series-s"; }),"processor","","we know of no step for that");
            Expect("the last steps are not for a part",Case(Player(p=>{ p.Quality="performance"; p.Resolution="1920x1080"; p.Upscaler="fsr"; }),Pc(R3070,8192),"1920x1080",Zone("Fast drive",12,0.3,0.2,7000),Zone("Downtown",19,0.02,0.2,7000)),"processor","");
            Expect("the card, but the processor in one part",Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Downtown",20,0.02,0.2,11000),Zone("Fast drive",25,0.3,0.2,11000)),"card","scale-down","In Fast drive the processor side was the limit");

            // "Measured" only for what was flown, on the card it was flown on.
            foreach(var c in new[]{ Case(Player(p=>p.Upscaler="fsr"),Pc(R5070,12282),"2560x1440",Zone("Downtown",26,0.08,0.2,11000)), Case(Player(p=>{ p.Quality="native"; p.Resolution="3840x2160"; }),Pc(R5070,12282),"3840x2160",Zone("Downtown",16,0.08,0.2,11000)), Case(Player(p=>p.Quality="balanced"),Pc(R5070,12282),"3440x1440",Zone("Fast drive",26,0.15,0.2,11000)) })
                Require(Only(c,"scale-down").basis=="Estimated from runs on an RTX 5070","an estimate is called "+Only(c,"scale-down").basis);
            foreach(var (card,mib,basis,ticked) in new[]{ (R5070,12282,"Measured on an RTX 5070",true),(R3070,8192,"Estimated from runs on an RTX 5070",true),("NVIDIA GeForce RTX 5080",16303,"Never measured on a card of this size",false) }) {
                var back=Only(Case(Player(p=>p.SmallVramMargin=true),Pc(card,mib),"1920x1080",Zone("Fast drive",45,0.15,0.01,mib*0.9,1450,12)),"reserve-back"); Require(back.basis==basis && back.ticked==ticked,card+": the reserve is "+back.basis);
            }

            // What Automatic frees is worked out for this card and number.
            Func<int,string,Action<Profile>,AdviceItem> stream=(mib,number,set)=>Only(Case(Player(p=>{ p.StreamBudget=number; set?.Invoke(p); }),Pc(mib>10000 ? R5070 : R3070,mib),"1920x1080",Zone("Fast drive",28,0.15,0.02,mib*0.9)),"stream-auto");
            Require(stream(8192,"3000",null).effect.StartsWith("Frees up to 0.5 GB",StringComparison.Ordinal) && stream(12282,"4096",null).effect.StartsWith("Frees up to 1 GB",StringComparison.Ordinal) && stream(12282,"4096",p=>p.RayReconstruction=true).effect.StartsWith("Frees up to 1.4 GB",StringComparison.Ordinal) && stream(8192,"2500",null)==null,
                "what Automatic frees: "+stream(8192,"3000",null)?.effect+" "+stream(12282,"4096",null)?.effect);

            // Frames held back on purpose are not the processor's doing.
            Action<Profile> smooth=p=>p.Advanced["LARP_FRAME_PACING"]="smooth";
            Expect("even frame pacing",Case(Player(smooth),Pc(R5070,12282),"2560x1440",Zone("Fast drive",25,0.3,0.2,11000)),"pacing","pacing-off","“Even frame pacing” on","How much is not known","run again");
            Require(!Only(Case(Player(smooth),Pc(R5070,12282),"2560x1440",Zone("Fast drive",25,0.3,0.2,11000)),"pacing-off").ticked,"pacing off is ticked beforehand");
            Expect("pacing with a busy card",Case(Player(smooth),Pc(R5070,12282),"2560x1440",Zone("Downtown",25,0.02,0.2,11000)),"card","scale-down");
            Expect("too slow for pacing to hold it",Case(Player(smooth),Pc(R5070,12282),"2560x1440",Zone("Fast drive",15,0.3,0.2,11000)),"processor","");
            Expect("pacing beside frame generation",Case(Player(p=>{ smooth(p); p.FrameGen="2x"; }),Pc(R5070,12282),"2560x1440",Zone("Fast drive",25,0.3,0.2,11000)),"processor","");
            Expect("pacing set for the whole of Windows",Changed(Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Fast drive",25,0.3,0.2,11000)),c=>{ c.Result.switches["LARP_FRAME_PACING"]="smooth"; c.Windows=n=>n=="LARP_FRAME_PACING" ? "smooth" : null; }),"pacing","","whole of Windows");

            // Ray Reconstruction by the card: the slower card gains more, never less.
            double? Factor(string card,int mib) { return Advice.CardFactor(AdvicePc.From(Pc(card,mib),true)); }
            // Slower than any card of its series that NVIDIA lists: no figure, as that one's would be too small.
            foreach(string small in new[]{ R2060,"NVIDIA GeForce RTX 4060","NVIDIA GeForce RTX 5060 Ti","NVIDIA GeForce RTX 3050" }) Require(Factor(small,8192)==null,small+" has a figure of a faster card: "+Factor(small,8192));
            Require(Factor("NVIDIA GeForce RTX 5070 Ti",16303)==1 && Factor("NVIDIA GeForce RTX 4070",12282)<1 && Factor("NVIDIA GeForce RTX 3090",24576)>1,"the next slower card of the series");
            Require(Factor("NVIDIA GeForce RTX 3060",12288)>Factor(R3070,8192) && Factor(R3070,8192)>2 && Factor(R5070,12282)==1 && Factor(R4090,24564)<0.6,"Ray Reconstruction by card: "+Factor(R3070,8192)+" "+Factor(R4090,24564));
            Func<string,int,AdviceCase> heavy=(card,mib)=>Case(Player(p=>{ p.RayReconstruction=true; p.Quality="performance"; }),Pc(card,mib),"2560x1440",Zone("Downtown",26,0.02,0.2,mib*0.9));
            Require(Only(heavy(R3070,8192),"rr-off").High<6.5 && Only(heavy(R4090,24564),"rr-off").High<Only(heavy(R5070,12282),"rr-off").High && Only(heavy(R5070,12282),"rr-off").High<Only(heavy(R3070,8192),"rr-off").High,"what Ray Reconstruction off gives by card");
            var later=heavy(R5070,12282); later.Pc.Card="RTX 6070"; var unlisted=Only(later,"rr-off"); Require(unlisted.effect=="Should be faster. How much is not known." && unlisted.basis=="Never measured","a figure for a card NVIDIA lists none for: "+unlisted.effect);

            Expect("a 32:9 screen",Case(Player(p=>{ p.Upscaler="fsr"; p.Quality="performance"; p.Resolution="5120x1440"; }),Pc(Rx9070,16304),"5120x1440",Zone("Downtown",24,0.02,0.2,15000)),"card","");
        }

        /// What it goes by is not what it seems, or not there.
        static void Doubtful() {
            Expect("an unknown card",Case(Player(p=>p.Upscaler="fsr"),Pc("Some new card",16000),"1920x1080",Zone("Downtown",24,0.02,0.2,15000)),"card","scale-down","not recognised");
            var doubted=Advice.Make(Case(Player(p=>p.RayReconstruction=true),Pc(R3070,8192),"2560x1440",Zone("Downtown",24,0.3,0.2,15000)));
            Require(doubted.PcLine.Contains("not recognised") && !doubted.PcLine.Contains("3070"),"a card smaller than the run's memory is believed: "+doubted.PcLine);
            Expect("another size chosen in the game",Changed(Case(Player(),Pc(R5070,12282),"1920x1080",Zone("Downtown",24,0.02,0.2,11000)),c=>c.Result.upscaler="dlss, 50% of the output"),"card","");
            Expect("a variable set for the whole of Windows",Changed(Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Downtown",24,0.3,0.2,11000)),c=>{ c.Result.switches["LARP_DEFER_LISTS"]="1"; c.Windows=n=>n=="LARP_DEFER_LISTS" ? "1" : null; }),"processor","");
            Expect("texture detail set in the game",Changed(Case(Player(p=>p.Console="series-s"),Pc(R2060,6144),"1920x1080",Zone("Fast drive",36,0.15,0.02,5000,400,6)),c=>c.TextureDetail="1 level down"),"memory","");

            Expect("no figures",Case(Player(),Pc(R5070,12282),"2560x1440"),"unusable","","no figures");
            Expect("a game that ended early",Changed(Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Downtown",24,0.02,0.2,11000)),c=>c.Result.provisional=true),"unusable","","no advice");
            Expect("parts not finished, or too short",Changed(Case(Player(),Pc(R5070,12282),"2560x1440",Zone("A",24,0.02,0.2,11000),Zone("B",24,0.02,0.2,11000)),c=>{ c.Result.zones[0].completed=false; c.Result.zones[1].frames=40; }),"unusable","");
            Expect("stopped after one part",Changed(Case(Player(p=>p.Quality="performance"),Pc(R4090,24564),"2560x1440",Zone("Downtown",70,0.35,0.5,23000)),c=>c.Result.finished=false),"good","","did not finish","so far");
            Expect("an output that is none",Case(Player(),Pc(R5070,12282),"",Zone("Downtown",24,0.02,0.2,11000)),"card","");
        }

        /// Many PCs, profiles and runs: what must hold for every one of them.
        static void Many() {
            int seen=0, most=0; var clock=Stopwatch.StartNew();
            foreach(var card in new[]{ (R2060,6144),("NVIDIA GeForce GTX 1660 SUPER",6144),(R3070,8192),(R5070,12282),("NVIDIA GeForce RTX 5070 Ti",16303),(R4090,24564),("AMD Radeon RX 6600",8176),(Rx9070,16304),(Rx7900,24560),(Arc,12216),("Unknown thing",0) })
            foreach(string console in new[]{ "series-s","series-x" }) foreach(string upscaler in new[]{ "dlss","fsr","off" }) foreach(string quality in new[]{ "native","balanced","performance" })
            foreach(bool heavy in new[]{ false,true }) foreach(double fps in new[]{ 14.0,28,32,70 }) foreach(double waits in new[]{ 0.02,0.15,0.4 }) foreach(double free in new[]{ 0.01,0.3 }) foreach(double worst in new[]{ 60.0,900 }) foreach(bool split in new[]{ false,true }) {
                var p=Player(x=>{ x.Console=console; x.Upscaler=upscaler; x.Quality=quality; x.RayReconstruction=heavy && upscaler=="dlss"; x.SmallVramMargin=heavy; x.DlssPreset=heavy ? "M" : "Automatic";
                    x.FrameGen=heavy ? "4x" : "off"; x.Generator=upscaler=="dlss" ? "dlss" : "fsr"; x.Resolution=console=="series-s" ? "Profile default" : "3840x2160"; });
                double budget=Math.Max(card.Item2,6000)*0.9;
                var c=Case(p,Pc(card.Item1,card.Item2,16,120),console=="series-s" ? "1920x1080" : "3840x2160",Zone("A",fps,waits,free,budget,worst,0,heavy ? fps*4 : null),Zone("B",fps*1.2,split ? 0.42-waits : waits,free,budget));
                var a=Advice.Make(c); Whole(card.Item1+" "+upscaler+" "+quality+" "+fps+" "+waits+" "+free+" "+worst,a,c); seen++; most=Math.Max(most,a.Items.Count);
            }
            Require(seen==38016 && most==4,"made-up runs: "+seen+", most suggestions "+most+", "+clock.ElapsedMilliseconds+" ms");
        }

        /// What must be true of any advice.
        static void Whole(string what,Advice a,AdviceCase c) {
            var all=a.Items; string ids=Ids(a);
            Require(a.Said.Length>0 && all.Count<=4 && all.Select(i=>i.id).Distinct().Count()==all.Count && !(a.Limit=="good" && all.Count>0) && !(a.Optional && all.Count>1),what+": "+a.Limit+" with "+ids);
            foreach(string text in new[]{ a.Said,a.Note,a.Figures }.Concat(all.SelectMany(i=>new[]{ i.setting,i.now,i.then,i.why,i.effect,i.basis,i.cost })))
                Require(text!=null && !Regex.IsMatch(text,"NaN|Infinity|∞|  |\\.\\.|(^| )-\\d"),what+": odd words: "+text);
            foreach(var item in all) {
                Require(item.setting.Length>0 && item.now.Length>0 && item.then.Length>0 && item.now!=item.then && item.why.Length>0 && item.effect.Length>0 && item.cost.Length>0 && Regex.IsMatch(item.basis,"^(Measured|Estimated|Never measured|Seen)"),what+": "+item.id+" is not whole: "+item.now+" to "+item.then);
                Require(item.id!="rt-off" || !item.ticked && all.Last()==item && !ids.Contains("scale-down") && !ids.Contains("output-down"),what+": ray tracing off is ticked beforehand or not the last step: "+ids);
                foreach(var x in item.Changes) {
                    Require(x.From!=x.To && AdviceChange.Get(c.Used,x.Key)==x.From,what+": "+x.Key+" from "+x.From+" to "+x.To);
                    Require(!(x.Key=="SmallVramMargin" && x.To=="true") && x.Key!="CardBudget" && !(x.Key.StartsWith("Advanced.",StringComparison.Ordinal) && x.To!=null && x.Key!="Advanced.LARP_TEXTURE_DETAIL"),what+": suggests what is known to do harm: "+x.Key);
                    Require(c.Pc.Maker=="NVIDIA" || x.To!="dlss" && x.Key!="DlssPreset" && !(x.Key=="RayReconstruction" && item.id!="rt-off"),what+": "+x.Key+" for a card that has it not");
                    Require(a.Limit!="processor" || item.Only.Length>0 && !item.ticked && item.Only!="A" || !new[]{ "Quality","Resolution","RayReconstruction","RayTracing","Console","DlssPreset" }.Contains(x.Key),what+": a lower picture where the processor is the limit: "+x.Key);
                }
            }
            Require(all.SelectMany(i=>i.Changes).GroupBy(x=>x.Key).All(g=>g.Select(x=>x.To).Distinct().Count()==1) && !(ids.Contains("scale-") && ids.Contains("output-down")) && !(ids.Contains("series-s") && ids.Contains("output-down")),what+": suggestions against each other: "+ids);
        }

        /// Before and after.
        static void Comparisons() {
            BenchmarkRun.Result Flown(double a,double b,double longest)=>Case(Player(),Pc(R5070,12282),"2560x1440",Zone("Downtown",a,0.1,0.2,11000,longest),Zone("Port",b,0.1,0.2,11000)).Result;
            AdviceCompare.View Against(BenchmarkRun.Result before,BenchmarkRun.Result after,bool others=false)=>AdviceCompare.Make(before,after,new List<AdviceCompare.Change>(),others);
            var same=Against(Flown(30,40,70),Flown(31,40.5,70)); Require(same.said.StartsWith("No clear difference",StringComparison.Ordinal) && same.rows.Count==4 && same.note=="","two runs alike: "+same.said);
            // Two runs with the same settings have differed by up to 7 %.
            foreach(var (was,now,word) in new (double,double,string)[]{ (30,32,"No clear"),(32,30,"No clear"),(30,32.7,"A little faster"),(32.7,30,"A little slower"),(30,34,"Faster"),(34,30,"Slower") }) {
                var close=Against(Flown(was,was,70),Flown(now,now,70)); Require(close.said.StartsWith(word,StringComparison.Ordinal) && close.said.Contains("may be chance")==word.StartsWith("A little",StringComparison.Ordinal),was+" to "+now+": "+close.said);
            }
            var faster=Against(Flown(30,40,900),Flown(36,44,70),true); Require(faster.said.StartsWith("Faster: 35.0 frames a second before, 40.0 now",StringComparison.Ordinal) && faster.said.Contains("did not come back") && faster.note.Contains("Other settings") && faster.rows[1].change=="+20 %" && faster.rows[3].before=="0.9 s","a faster run: "+faster.said+" "+faster.rows[3].before);
            var slower=Against(Flown(30,40,70),Flown(25,33,400)); Require(slower.said.StartsWith("Slower",StringComparison.Ordinal) && slower.said.Contains("froze for 0.4 s"),"a slower run: "+slower.said);
            var half=Flown(36,44,70); half.zones.RemoveAt(1); var cut=Against(Flown(30,40,70),half); Require(cut.said.Contains("30.0 frames a second before, 36.0 now") && cut.note.Contains("both runs"),"a run stopped halfway is compared with all parts: "+cut.said);
            Require(cut.rows[0].name=="Average of these parts" && same.rows[0].name=="All parts","one part of two is called all parts: "+cut.rows[0].name);
            // One part faster, one slower; and the words never speak against the figures beside them.
            var mixed=Against(Flown(20,60,70),Flown(24,50,70)); Require(mixed.said.StartsWith("Mixed: faster in Downtown, slower in Port. On average 40.0 frames a second before, 37.0 now.",StringComparison.Ordinal),"one part faster, one slower: "+mixed.said);
            foreach(double a in new[]{ 18.0,25,40 }) foreach(double b in new[]{ 30.0,60,110 }) foreach(double c in new[]{ 0.8,0.95,1,1.09,1.3 }) foreach(double d in new[]{ 0.8,0.95,1,1.09,1.3 }) {
                var pair=Against(Flown(a,b,70),Flown(a*c,b*d,70)); double gain=a*c+b*d-a-b; Require(!(pair.said.Contains("aster: ") && gain<=0 || pair.said.Contains("lower: ") && gain>=0),"the words against the figures: "+pair.said);
            }
            // A run whose world stood still shows more frames than new pictures: compared by the new ones, if both have them.
            var stood=Flown(36,44,70); foreach(var z in stood.zones) z.moving=z.fps-8; var moved=Flown(30,40,70);
            Require(Against(moved,stood).said.StartsWith("Faster",StringComparison.Ordinal),"one run without the figure");
            foreach(var z in moved.zones) z.moving=z.fps; var real=Against(moved,stood);
            Require(real.said.StartsWith("Slower: 35.0 frames a second before, 32.0 now",StringComparison.Ordinal) || real.said.StartsWith("A little slower: 35.0 frames a second before, 32.0 now",StringComparison.Ordinal),"compared by frames of a standing world: "+real.said);
            Require(real.note.Contains("stood still") && real.rows[1].after=="28.0","the note or the rows: "+real.note);
            half.zones.Clear(); Require(Against(Flown(30,40,70),half).rows.Count==0,"a run without figures is compared");
        }

        // ---- the buttons -------------------------------------------------------------------------

        /// result.json as the runtime writes it (benchmark-contract.md).
        internal static string Written(Profile p,IDictionary<string,string> switches,string output,bool finished,bool provisional,params BenchmarkRun.Zone[] zones) {
            var root=new Dictionary<string,object> {
                {"format","liveleek-benchmark-1"}, {"finished",finished}, {"reason",finished ? "" : "The run was stopped."}, {"version","1.3.58.ribbit"},
                {"game",new { fps=Math.Round(zones.Average(z=>z.fps.Value),1), low1=Math.Round(zones.Min(z=>z.low1.Value),1), median_ms=zones[0].median, p99_ms=58.0, frames=6000 }},
                {"zones",zones.Select(z=>new { z.name, z.completed, z.fps, z.low1, median_ms=z.median, worst_ms=z.worst, z.frames, within_33ms_percent=z.within33, frames_over_100ms=z.over100, card_empty_ms=z.empty, card_memory_mb=z.memory, card_memory_budget_mb=z.budget, shown_fps=z.shown }).ToArray()},
                {"settings",new { output, upscaler=Drawn(p), frame_generation=Made(p), ray_tracing=p.RayTracing ? "on" : "off", switches }}
            };
            if(provisional) root["provisional"]=true;
            return JsonSerializer.Serialize(root);
        }

        /// Two launchers on one folder: the second to save takes the other's changes in, says so, and
        /// saves only when asked once more.
        static void TwoLaunchers(string folder) {
            Install one=new Install(folder), two=new Install(folder); Profile a=one.Read(), b=two.Read(); a.ModsEnabled=true; a.Console="series-x"; one.Save(a); b=two.Read(); string first=File.ReadAllText(one.Saved);
            using(var left=new Launcher(one,a,null,true)) using(var right=new Launcher(two,b,null,true)) {
                JsonElement Ask(Launcher host,object request)=>JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(request)));
                bool Failed(JsonElement s)=>s.GetProperty("failed").GetBoolean();
                Ask(left,new { kind="navigate", page="Settings" }); Require(!Failed(Ask(right,new { kind="console", value="Xbox Series S" })),"the second launcher cannot save");
                var refused=Ask(left,new { kind="set", id=Id(Ask(left,new { kind="poll" }),"Use more VRAM: keep a smaller safety margin"), value=!a.SmallVramMargin });
                Require(Failed(refused) && refused.GetProperty("message").GetString()==Install.ChangedElsewhere && refused.GetProperty("console").GetString()=="Xbox Series S" && refused.GetProperty("tree").GetRawText().Contains("\"text\":\"Xbox Series S\"") && File.ReadAllText(one.Saved)==new JsonCodec().Serialize(b),"another launcher's change was overwritten, or is not shown: "+refused.GetProperty("message").GetString());
                bool was=a.SmallVramMargin; Require(!Failed(Ask(left,new { kind="set", id=Id(Ask(left,new { kind="poll" }),"Use more VRAM: keep a smaller safety margin"), value=!was })) && new Install(folder).Read() is Profile both && both.SmallVramMargin==!was && both.Console=="series-s","the change made once more: ");
                // The Mods switch saves by another way.
                bool stopped=false; try { Ask(right,new { kind="mods", action="switch", value=false }); } catch(InvalidOperationException e) { stopped=e.Message==Install.ChangedElsewhere; }
                Require(stopped && b.ModsEnabled && b.SmallVramMargin==!was,"the Mods switch overwrote another launcher's change"); Ask(right,new { kind="mods", action="switch", value=false }); Require(!new Install(folder).Read().ModsEnabled,"the Mods switch, once more");
            }
        }
        static int Id(JsonElement state,string name) {
            var pending=new Stack<JsonElement>(); pending.Push(state.GetProperty("tree"));
            while(pending.Count>0) {
                var at=pending.Pop();
                if(at.ValueKind==JsonValueKind.Array) { foreach(var x in at.EnumerateArray()) pending.Push(x); continue; }
                if(at.ValueKind!=JsonValueKind.Object) continue;
                if(at.TryGetProperty("type",out var type) && type.GetString()=="check" && (at.TryGetProperty("name",out var called) && called.ValueKind==JsonValueKind.String && called.GetString()==name || at.GetProperty("text").GetString()==name)) return at.GetProperty("id").GetInt32();
                foreach(var x in at.EnumerateObject()) pending.Push(x.Value);
            }
            throw new Exception("Advice: no switch is called "+name);
        }

        internal static void Window(string scratch) {
            string root=Path.Combine(scratch,"advice-"+Guid.NewGuid().ToString("N"));
            var program=Launcher.BenchmarkProgram; var young=BenchmarkRun.Young; var names=SaveSearch.ProcessNames; var hardware=AdviceRun.Hardware; var after=Launcher.AdviceSaved;
            try {
                SaveSearch.ProcessNames=()=>new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "explorer" }; BenchmarkRun.Young=TimeSpan.Zero;
                var install=new Install(Path.Combine(root,"Liveleek"));
                Directory.CreateDirectory(install.Shaders); File.WriteAllText(install.Runtime,"inert"); File.WriteAllText(Path.Combine(install.Shaders,"t.dxil"),"inert");
                var profile=Player(p=>{ p.Game=Path.Combine(root,"game"); p.SmallVramMargin=true; p.RayReconstruction=true; p.Resolution="3440x1440"; });
                profile.Advanced["LARP_ANISO"]="8";
                Directory.CreateDirectory(profile.Game); File.WriteAllText(install.GameExe(profile),"inert");
                File.WriteAllText(Path.Combine(profile.Game,"MicrosoftGame.config"),"<Game><TitleId>"+SaveSearch.Title+"</TitleId></Game>");
                Directory.CreateDirectory(install.Full(profile.Dlss)); File.WriteAllText(Path.Combine(install.Full(profile.Dlss),"nvngx_dlss.dll"),"inert");
                install.Save(profile); BenchmarkTests.Player(install,profile,new DateTime(2026,12,20,18,30,0,DateTimeKind.Utc)); BenchmarkTests.Files(install);
                AdviceRun.Hardware=()=>Pc(R5070,12282);

                // The run writes what the runtime would for the settings it was really given.
                var tight=new[]{ Zone("Downtown",24,0.08,0.1,11000), Zone("Fast drive",40,0.12,0.02,11000,1450,12) }; var zones=tight; bool finished=true, provisional=false; string instead=null; Action during=null; string given=""; int leaves=0;
                Launcher.BenchmarkProgram=start=> {
                    var switches=start.EnvironmentVariables.Keys.Cast<string>().Where(k=>k.StartsWith("LARP_",StringComparison.OrdinalIgnoreCase)).ToDictionary(k=>k.ToUpperInvariant(),k=>start.EnvironmentVariables[k]);
                    // Which reserve "Use more VRAM" sends can go by the card of the PC this runs on. Here it is always the small one.
                    if(switches.TryGetValue("LARP_VRAM_MARGIN_MB",out given)) switches["LARP_VRAM_MARGIN_MB"]="small"; else given="";
                    File.WriteAllText(Path.Combine(start.EnvironmentVariables["LARP_BENCHMARK"],"results","result.json"),instead ?? Written(profile,switches,"3440x1440",finished,provisional,zones));
                    during?.Invoke();
                    return new ProcessStartInfo(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.System),"cmd.exe"),"/c exit "+leaves) { UseShellExecute=false, CreateNoWindow=true, RedirectStandardOutput=true, RedirectStandardError=true };
                };
                var ui=new UiState { Tour=UiState.TourNow };
                using(var host=new Launcher(install,profile,null,true)) {
                    host.StartWeb(ui,false,_=>{ });
                    JsonElement Dispatch(object request)=>JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(request)));
                    JsonElement Bench(JsonElement s)=>s.GetProperty("benchmark"); JsonElement Poll()=>Dispatch(new { kind="poll" });
                    bool Failed(JsonElement s)=>s.GetProperty("failed").GetBoolean(); string Said(JsonElement s)=>s.GetProperty("message").GetString();
                    JsonElement Fly(string how="start-own") {
                        var now=Dispatch(new { kind="benchmark", action=how }); Require(!Failed(now),"the run did not start: "+Said(now));
                        Require(!Bench(now).GetProperty("active").GetBoolean() || Bench(now).GetProperty("advice").ValueKind==JsonValueKind.Null && Bench(now).GetProperty("compare").ValueKind==JsonValueKind.Null,"advice while a run is made");
                        for(long end=Environment.TickCount64+30000;Environment.TickCount64<end;Thread.Sleep(15)) { Application.DoEvents(); now=Poll(); if(!Bench(now).GetProperty("active").GetBoolean()) return Bench(now); }
                        throw new Exception("Advice: the run did not end.");
                    }
                    string[] Offered(JsonElement a)=>a.GetProperty("items").EnumerateArray().Select(i=>i.GetProperty("id").GetString()).ToArray();
                    JsonElement Use(JsonElement a,params string[] ticked)=>Dispatch(new { kind="benchmark", action="advice-use", id=a.GetProperty("id").GetString(), ticked });
                    JsonElement Undo()=>Dispatch(new { kind="benchmark", action="advice-undo" });
                    string State(JsonElement s)=>Bench(s).GetProperty("advice").GetProperty("state").GetString();
                    string Disk()=>File.ReadAllText(install.Saved); string Now()=>new JsonCodec().Serialize(profile);

                    var bench=Fly(); var advice=bench.GetProperty("advice"); string first=Disk();
                    Require(given.Length>0 && String.Join(" ",Offered(advice)).StartsWith("reserve-back scale-down",StringComparison.Ordinal) && advice.GetProperty("limit").GetString()=="card","the advice of a run: "+advice);
                    Require(advice.GetProperty("state").GetString()=="offer" && advice.GetProperty("pc").GetString().StartsWith("RTX 5070 (12 GB)",StringComparison.Ordinal) && advice.GetProperty("applied").ValueKind==JsonValueKind.Null && bench.GetProperty("compare").ValueKind==JsonValueKind.Null,"what is offered first");
                    Require(!advice.ToString().Contains(Path.GetFileName(root)),"a folder of this PC is in the advice");

                    // Refused, and nothing changed: nothing ticked, unknown, another run's.
                    void Refused(JsonElement s,string why,string word) { Require(Failed(s) && Said(s).Contains(word) && Disk()==first && Now()==first && !File.Exists(install.BeforeAdvice),why+": "+Said(s)); }
                    Refused(Use(advice),"nothing ticked","Tick at least one"); Refused(Use(advice,"reserve-back","nonsense"),"an unknown one","not there any more"); Refused(Use(advice,"rt-off"),"one that was not offered","Tick at least one");
                    Refused(Dispatch(new { kind="benchmark", action="advice-use", id="run-0", ticked=new[]{ "reserve-back" } }),"an earlier run's","earlier run"); Refused(Undo(),"undo of nothing","nothing to undo");
                    // A failure in the middle: the file is written, then something goes wrong.
                    foreach(var fault in new Action[]{ ()=>throw new IOException("disk full."), ()=>File.WriteAllText(install.Saved,"{\"Con") }) {
                        Launcher.AdviceSaved=fault; var broken=Use(advice,"reserve-back","scale-down");
                        Require(Failed(broken) && Said(broken).Contains("Nothing was changed") && Disk()==first && Now()==first && State(broken)=="offer" && Bench(broken).GetProperty("advice").GetProperty("applied").ValueKind==JsonValueKind.Null,"a failure in the middle: "+Said(broken));
                    }
                    Launcher.AdviceSaved=()=>{ };
                    // The file cannot be replaced at all.
                    using(new FileStream(install.Saved,FileMode.Open,FileAccess.Read,FileShare.Read)) { var held=Use(advice,"reserve-back"); Require(Failed(held) && Now()==first,"a file in use: "+Said(held)); }
                    Require(Disk()==first,"a file in use was changed");

                    // Only what is ticked, and the copy first.
                    var done=Use(advice,"reserve-back","scale-down"); var a=Bench(done).GetProperty("advice");
                    Require(!Failed(done) && Said(done).StartsWith("2 suggested settings",StringComparison.Ordinal) && !profile.SmallVramMargin && profile.Quality=="balanced" && profile.RayReconstruction && profile.Advanced["LARP_ANISO"]=="8" && Disk()==Now() && File.ReadAllText(install.BeforeAdvice)==first,"applied: "+Said(done));
                    Require(State(done)=="applied" && a.GetProperty("applied").GetArrayLength()==2 && a.GetProperty("applied")[1].GetProperty("then").GetString()=="Balanced","what was applied is not shown: "+a);
                    Require(Failed(Use(advice,"rr-off")),"applied twice for one run");
                    // Undo: exactly as before. What the player has set since stays.
                    var undone=Undo(); Require(!Failed(undone) && Disk()==first && Now()==first && State(undone)=="offer","undo: "+Said(undone));
                    Use(advice,"reserve-back","scale-down"); profile.Quality="native"; install.Save(profile);
                    string before=File.ReadAllText(install.BeforeAdvice); undone=Undo(); Require(File.ReadAllText(install.BeforeAdvice)==before && before==first && !File.Exists(install.Saved+".before-undo"),"undo wrote over the copy from before the suggestions");
                    Require(!Failed(undone) && Said(undone).Contains("but for") && profile.SmallVramMargin && profile.Quality=="native","undo took the player's own change: "+Said(undone));
                    // The profile is not the one of the run: nothing is applied to it.
                    Require(State(undone)=="stale" && Failed(Use(advice,"reserve-back")) && profile.SmallVramMargin,"advice for other settings was applied");
                    profile.Quality="quality"; install.Save(profile); Require(State(Poll())=="offer","back at the run's settings it is not offered");

                    // The game's own settings are settings of the run too: the ones it is started with.
                    string own=install.SettingsFile(profile), theirs=File.Exists(own) ? File.ReadAllText(own) : null; void Ini(string text) { File.WriteAllText(own,text); File.SetLastWriteTimeUtc(own,DateTime.UtcNow.AddSeconds(text.Length)); }
                    Ini("[Graphics]\nshadow_soft_shadows = off\n"); Require(State(Poll())=="stale" && Failed(Use(advice,"reserve-back")),"a change in the game's own settings is not noticed");
                    Ini("; a remark\nshadow_soft_shadows = default\n"); if(theirs==null) Require(State(Poll())=="offer","a value of default counts as a change");
                    if(theirs==null) File.Delete(own); else Ini(theirs);
                    string xml=Path.Combine(Path.GetDirectoryName(own),"storage","settings","settings.xml"); Directory.CreateDirectory(Path.GetDirectoryName(xml)); File.WriteAllText(xml,"<x/>"); Require(State(Poll())=="stale","a change in the game's settings.xml is not noticed");
                    Directory.Delete(Path.GetDirectoryName(Path.GetDirectoryName(xml)),true); Require(State(Poll())=="offer","back at the game's settings of the run it is not offered");

                    // Keep: remembered for these settings on this PC, in the file of the window too.
                    var kept=Dispatch(new { kind="benchmark", action="advice-keep", id=advice.GetProperty("id").GetString() });
                    Require(!Failed(kept) && Bench(kept).GetProperty("advice").GetProperty("kept").GetBoolean() && Disk()==first && UiState.Load(install).AdviceKept.Count==1,"keep is not remembered");
                    advice=Fly().GetProperty("advice"); Require(advice.GetProperty("kept").GetBoolean() && Offered(advice).Length>0,"asked again after keep");
                    AdviceRun.Hardware=()=>Pc("NVIDIA GeForce RTX 4070",12282); advice=Fly().GetProperty("advice"); Require(!advice.GetProperty("kept").GetBoolean(),"keep counts for another PC");
                    AdviceRun.Hardware=()=>Pc(R5070,12282); advice=Fly().GetProperty("advice"); Require(advice.GetProperty("kept").GetBoolean(),"keep was forgotten");

                    // Applied after all, and run again: before and after, also past a run that came to nothing.
                    Require(!Failed(Use(advice,"reserve-back","scale-down")) && ui.AdviceKept.Count==0,"applying does not take the keep back");
                    instead="{\"format\":"; bench=Fly(); Require(bench.GetProperty("advice").GetProperty("limit").GetString()=="unusable" && bench.GetProperty("compare").GetProperty("said").GetString().Contains("no figures") && bench.GetProperty("advice").GetProperty("applied").GetArrayLength()==2,"a second run that is damaged: "+bench.GetProperty("compare"));
                    instead=null; zones=new[]{ Zone("Downtown",36,0.08,0.14,11000), Zone("Fast drive",44,0.1,0.12,11000,80) }; bench=Fly(); var compare=bench.GetProperty("compare");
                    Require(given=="" && compare.GetProperty("said").GetString().StartsWith("Faster: 32.0 frames a second before, 40.0 now",StringComparison.Ordinal) && compare.GetProperty("changes").GetArrayLength()==2 && compare.GetProperty("note").GetString()=="" && bench.GetProperty("advice").GetProperty("limit").GetString()=="good","before and after: "+compare);
                    undone=Undo(); Require(!Failed(undone) && Disk()==first && Offered(Bench(undone).GetProperty("advice")).Length==0,"undo after the comparison: "+Said(undone));
                    bench=Fly(); Require(bench.GetProperty("compare").ValueKind==JsonValueKind.Null && bench.GetProperty("advice").GetProperty("applied").ValueKind==JsonValueKind.Null,"a later run is still compared, or offers Undo");
                    // Another change in between, in the game's own settings: the table says that it was not all.
                    var quick=zones; zones=tight; advice=Fly().GetProperty("advice"); Require(!Failed(Use(advice,"reserve-back")),"applied once more"); Ini("shadow_soft_shadows = off\n"); zones=quick; compare=Fly().GetProperty("compare");
                    Require(compare.GetProperty("note").GetString().Contains("Other settings"),"a change in the game's own settings is credited to the suggestions: "+compare);
                    if(theirs==null) File.Delete(own); else Ini(theirs);
                    Require(!Failed(Undo()) && Disk()==first,"undo after a second change");

                    // A run from another save in between is not compared, and takes nothing from the next one of the first save.
                    var pin=BenchmarkSave.Pin; var network=BenchmarkSave.Network;
                    try {
                        BenchmarkSaveTests.Shown(install,r=>Dispatch(r),(a,b,c)=>{ });
                        zones=tight; Require(!Failed(Use(Fly().GetProperty("advice"),"reserve-back")),"applied before a run from another save"); zones=quick; compare=Fly("start").GetProperty("compare");
                        Require(compare.GetProperty("said").GetString().Contains("different saves") && compare.GetProperty("rows").GetArrayLength()==0,"runs from two saves: "+compare); compare=Fly().GetProperty("compare");
                        Require(compare.ValueKind!=JsonValueKind.Null && compare.GetProperty("rows").GetArrayLength()>0 && compare.GetProperty("changes").GetArrayLength()==1,"a run from another save took the comparison: "+compare);
                        Require(!Failed(Undo()) && Disk()==first,"undo after it"); Require(Fly().GetProperty("compare").ValueKind==JsonValueKind.Null,"it is compared for ever");
                        zones=tight; Require(!Failed(Use(Fly().GetProperty("advice"),"reserve-back")),"applied once more before it"); Fly("start"); Require(!Failed(Undo()) && Disk()==first && Fly().GetProperty("compare").ValueKind==JsonValueKind.Null,"what was undone is compared");
                    } finally { BenchmarkSave.Pin=pin; BenchmarkSave.Network=network; }

                    // Endings that give no advice, and a profile changed while the run is made.
                    zones=tight; finished=false; provisional=true; advice=Fly().GetProperty("advice"); Require(!advice.GetProperty("usable").GetBoolean() && Offered(advice).Length==0 && Failed(Use(advice,"reserve-back")),"advice from a game that ended early");
                    provisional=false; advice=Fly().GetProperty("advice"); Require(advice.GetProperty("usable").GetBoolean() && Offered(advice).Length>0 && advice.GetProperty("note").GetString().Contains("did not finish"),"a stopped run with one good part: "+advice);
                    // A crash: whatever it measured before, no settings are advised. Not for a game that was ended from outside.
                    foreach(int code in new[]{ 5,78,-1073741819 }) foreach(bool early in new[]{ true,false }) {
                        leaves=code; provisional=early; bench=Fly(); Require(bench.GetProperty("result").GetProperty("finished").GetBoolean()==false && bench.GetProperty("advice").ValueKind==JsonValueKind.Null && bench.GetProperty("compare").ValueKind==JsonValueKind.Null,"advice after a crash with code "+code+": "+bench.GetProperty("advice"));
                        Require(Failed(Use(advice,"reserve-back")),"advice was applied after a crash");
                    }
                    provisional=false; leaves=-1; Require(Fly().GetProperty("advice").GetProperty("usable").GetBoolean(),"no advice from a run that was ended after its last word");
                    // What was applied before a run that crashed can be undone, and the next good run is still compared.
                    leaves=0; finished=true; advice=Fly().GetProperty("advice"); Require(!Failed(Use(advice,"reserve-back")),"applied before a crash");
                    leaves=5; finished=false; advice=Fly().GetProperty("advice"); Require(advice.GetProperty("state").GetString()=="crashed" && !advice.GetProperty("usable").GetBoolean() && Offered(advice).Length==0 && advice.GetProperty("applied").GetArrayLength()==1,"no way back after a crash: "+advice);
                    leaves=0; finished=true; Require(Fly().GetProperty("compare").GetProperty("changes").GetArrayLength()==1,"the run after a crash is not compared");
                    undone=Undo(); Require(!Failed(undone) && Disk()==first,"undo after a crash: "+Said(undone));
                    // The result can come up over Settings: the advice works there, and the page shows the new values.
                    zones=tight; advice=Fly().GetProperty("advice"); Dispatch(new { kind="navigate", page="Settings" });
                    done=Use(advice,"reserve-back","scale-down"); Require(!Failed(done) && Said(done).StartsWith("2 suggested settings",StringComparison.Ordinal) && done.GetProperty("tree").GetRawText().Contains("\"text\":\"balanced\""),"the advice over Settings: "+Said(done));
                    undone=Undo(); Require(!Failed(undone) && Disk()==first && undone.GetProperty("tree").GetRawText().Contains("\"text\":\"quality\""),"undo over Settings: "+Said(undone)); Dispatch(new { kind="navigate", page="Play" });
                    foreach(string bad in new[]{ "","null","[]","{\"format\":\"liveleek-benchmark-1\",\"finished\":true,\"zones\":[{\"name\":\"A\",\"completed\":\"yes\",\"fps\":-1,\"frames\":1e999}],\"settings\":{\"switches\":[1]}}","{\"format\":\"liveleek-benchmark-1\",\"finished\":true,\"zones\":{},\"settings\":{\"switches\":{\"LARP_X\":5}}}" }) {
                        instead=bad; advice=Fly().GetProperty("advice"); Require(!advice.GetProperty("usable").GetBoolean() && Offered(advice).Length==0,"advice from a damaged result: "+bad);
                    }
                    instead=null; during=()=>profile.Quality="performance"; advice=Fly().GetProperty("advice"); during=null; Require(advice.GetProperty("state").GetString()=="stale" && Failed(Use(advice,"reserve-back")),"a profile changed during the run");
                    profile.Quality="quality"; install.Save(profile);
                    // The PC cannot be looked at: the result is there all the same.
                    AdviceRun.Hardware=()=>throw new InvalidOperationException("no"); bench=Fly(); Require(bench.GetProperty("result").GetProperty("finished").GetBoolean() && !bench.GetProperty("advice").GetProperty("usable").GetBoolean(),"no result without the hardware");
                    AdviceRun.Hardware=()=>Pc("Unknown thing",0); advice=Fly().GetProperty("advice"); Require(Offered(advice).Length>0 && !Offered(advice).Contains("reserve-back") && advice.GetProperty("note").GetString().Contains("not recognised"),"an unknown card: "+advice);
                    // A game that was started while the saves were copied: the run is not started beside it.
                    var alone=SaveSearch.ProcessNames; int made=Directory.GetDirectories(BenchmarkRun.Root(install)).Length; BenchmarkRun.CopyStep=_=>SaveSearch.ProcessNames=()=>new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "larp" };
                    JsonElement beside; try { beside=Dispatch(new { kind="benchmark", action="start-own" }); } finally { BenchmarkRun.CopyStep=null; SaveSearch.ProcessNames=alone; }
                    Require(Failed(beside) && Said(beside).Contains("Close the game first") && !Bench(beside).GetProperty("active").GetBoolean() && Directory.GetDirectories(BenchmarkRun.Root(install)).Length==made,"a game started during the copy: "+Said(beside));
                    // A start that fails leaves the last result and its advice.
                    var works=Launcher.BenchmarkProgram; Launcher.BenchmarkProgram=_=>new ProcessStartInfo(Path.Combine(root,"nothing.exe")) { UseShellExecute=false, RedirectStandardOutput=true, RedirectStandardError=true };
                    Require(Failed(Dispatch(new { kind="benchmark", action="start-own" })) && Bench(Poll()).GetProperty("advice").GetProperty("id").GetString()==advice.GetProperty("id").GetString(),"a start that failed took the advice"); Launcher.BenchmarkProgram=works;
                    // In use when the launcher is closed.
                    AdviceRun.Hardware=()=>Pc(R5070,12282); advice=Fly().GetProperty("advice"); done=Use(advice,"reserve-back","scale-down"); Require(!Failed(done) && Bench(done).GetProperty("undo").GetArrayLength()==2,"applied before the launcher is closed: "+Said(done));
                }
                // Undo outlives the launcher: on Play and beside a crash report. What was changed later stays.
                var next=new Install(install.Root); var saved=next.Read();
                using(var host=new Launcher(next,saved,null,true)) {
                    JsonElement Ask(object request)=>JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(request)));
                    host.StartWeb(ui,false,_=>{ }); var now=Ask(new { kind="poll" });
                    Require(now.GetProperty("benchmark").GetProperty("undo").GetArrayLength()==2 && now.GetProperty("benchmark").GetProperty("result").ValueKind==JsonValueKind.Null && !saved.SmallVramMargin && saved.Quality=="balanced","Undo was forgotten with the launcher");
                    Ask(new { kind="console", value="Xbox Series S" });
                    CrashShown Shown(string id)=>new CrashShown { Id=id, What="It crashed.", Reason="No reason.", Advice=new string[0], Full="long", Short="short", File="", Folder=root };
                    host.CrashShow(Shown("1")); var report=Ask(new { kind="poll" }).GetProperty("crash"); Require(report.GetProperty("undo").GetArrayLength()==2 && !report.GetProperty("full").GetString().Contains("uggest"),"no Undo beside a crash report");
                    now=Ask(new { kind="benchmark", action="advice-undo" });
                    Require(!now.GetProperty("failed").GetBoolean() && saved.SmallVramMargin && saved.Quality=="quality" && saved.Console=="series-s" && now.GetProperty("crash").GetProperty("undo").ValueKind==JsonValueKind.Null && now.GetProperty("crash").GetProperty("note").GetString().StartsWith("Your settings are as they were") && now.GetProperty("benchmark").GetProperty("undo").ValueKind==JsonValueKind.Null && !File.Exists(next.AdviceInUse),"Undo after a restart: "+now.GetProperty("message").GetString());
                }
                foreach(string bad in new[]{ "","{","null","[null]","[{\"Run\":\"x\",\"Changes\":null}]","[{\"Run\":\"x\",\"Changes\":[{\"Key\":\"Nothing\",\"From\":\"a\",\"To\":\"b\"}]}]" }) {
                    File.WriteAllText(next.AdviceInUse,bad); using(var host=new Launcher(next,saved,null,true)) { host.StartWeb(ui,false,_=>{ }); Require(JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(new { kind="poll" }))).GetProperty("benchmark").GetProperty("undo").ValueKind==JsonValueKind.Null,"a damaged note of what is in use: "+bad); }
                }
                TwoLaunchers(install.Root);
            } finally {
                Launcher.BenchmarkProgram=program; BenchmarkRun.Young=young; SaveSearch.ProcessNames=names; AdviceRun.Hardware=hardware; Launcher.AdviceSaved=after;
                for(int again=20;Directory.Exists(root);again--) try { Directory.Delete(root,true); } catch(IOException) when(again>0) { Thread.Sleep(50); } catch(UnauthorizedAccessException) when(again>0) { Thread.Sleep(50); }
            }
        }
    }
}
