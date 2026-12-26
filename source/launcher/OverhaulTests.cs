using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;

namespace Liveleek {
    /// Made-up saves for the tests and the preview pictures. Only the header the launcher reads
    /// is written; the body is filler. Nobody's real save is ever opened for a test.
    internal static class SaveSamples {
        internal static byte[] Header(string label,double story,int slot,DateTime savedUtc,bool autosave=false) {
            var head=new byte[0x170+48];
            Encoding.ASCII.GetBytes("ASAV").CopyTo(head,0);
            BitConverter.GetBytes(1u).CopyTo(head,8);
            BitConverter.GetBytes(0x170u).CopyTo(head,0x14);
            BitConverter.GetBytes((ulong)new DateTimeOffset(DateTime.SpecifyKind(savedUtc,DateTimeKind.Utc)).ToUnixTimeSeconds()).CopyTo(head,0x20);
            var name=Encoding.Unicode.GetBytes((autosave ? "(Autosave) " : "")+label);
            Array.Copy(name,0,head,0x28,Math.Min(name.Length,0xFE));
            uint part=(uint)Math.Min(127,(int)Math.Round(1.27*story,MidpointRounding.AwayFromZero));
            BitConverter.GetBytes(part<<18).CopyTo(head,0x154);
            BitConverter.GetBytes((float)story).CopyTo(head,0x158);
            BitConverter.GetBytes((uint)(autosave ? 15 : slot)).CopyTo(head,0x15C);
            return head;
        }
        internal const string Service="00000000-0000-0000-0000-00007952987a";
        /// One container as the runtime leaves it: saves\<user>\<service>\<container>~<hash>\v<N>,
        /// with the manifest and the count of blobs it writes beside them.
        internal static string Write(string profileFolder,string container,int version,byte[] header) {
            string folder=Path.Combine(profileFolder,"saves",SaveSearch.User,Service,SaveSearch.ContainerFolder(container),"v"+version);
            Directory.CreateDirectory(folder);
            File.WriteAllBytes(Path.Combine(folder,"0"),header);
            File.WriteAllBytes(Path.Combine(folder,"manifest"),Manifest(container,"","blob"));
            File.WriteAllBytes(Path.Combine(folder,"blobs"),BitConverter.GetBytes(1u));
            return folder;
        }
        internal static byte[] Manifest(params string[] names) {
            return names.SelectMany(n=>{ var text=Encoding.UTF8.GetBytes(n); return BitConverter.GetBytes((uint)text.Length).Concat(text); }).ToArray();
        }
        /// A build's data folder with a few saves in it, and its storage folder.
        internal static void Build(string data,string title,DateTime newest,params (string Label,double Story)[] saves) {
            string profile=Path.Combine(data,title);
            for(int i=0;i<saves.Length;i++)
                Write(profile,i==0 ? "SARC0015" : "SARC"+(i-1).ToString("0000"),2,Header(saves[i].Label,saves[i].Story,i-1,newest.AddDays(-3*i).AddMinutes(-7*i),i==0));
            Directory.CreateDirectory(Path.Combine(profile,"storage"));
            File.WriteAllText(Path.Combine(profile,"storage","profile.bin"),"inert test storage");
        }
    }

    // Inert tests of what 1.3.58 added to the launcher: the tour's memory, the Settings switches
    // that are really runtime variables, reading a save's header, finding other builds' saves and
    // copying a set in. Everything happens in a scratch folder.
    internal static class OverhaulTests {
        static void Require(bool condition,string message) { if(!condition) throw new Exception("Overhaul: "+message); }
        static void Refuses(string message,Action action) {
            try { action(); } catch(InvalidOperationException) { return; } catch(IOException) { return; }
            throw new Exception("Overhaul: "+message);
        }

        /// `ready` is a profile the install can start (Install.Check is null); it is not changed.
        internal static void Run(Install install,Profile ready,string scratch) {
            string root=Path.Combine(scratch,"overhaul-"+Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(root);
            try {
                Tour(root);
                Settings(root);
                SameInstant(Path.Combine(root,"same-instant"));
                Switches(install,ready);
                Headers();
                Search(root);
                Windows();
                SaveTests.Run(root);
            } finally { Directory.Delete(root,true); }
        }

        /// liveleek.json after an edit by hand, damaged, held, and changed by another window.
        static void Settings(string root) {
            var install=new Install(Path.Combine(root,"by-hand")); Directory.CreateDirectory(install.Root);
            Func<string[]> kept=()=>Directory.GetFiles(install.Root,"liveleek.json.unreadable-*");
            const string twice="{\"Console\":\"series-s\",\"DefaultsAdded\":999,\"Advanced\":{\"LARP_ANISO\":\"8\",\"larp_aniso\":\"4\"}}";
            File.WriteAllText(install.Saved,twice); var p=install.Load(out string notice);
            Require(notice==null && p.Console=="series-s" && p.Advanced["LARP_ANISO"]=="4" && kept().Length==0,"one variable twice in different case: "+notice);
            install.Save(p); File.WriteAllText(install.Saved+".bak",twice); Require(install.ReadBackup().Advanced["LARP_ANISO"]=="4","the same in the previous profile");
            // Damaged: the previous profile, and the damaged file is kept before anything is saved over it. Once.
            File.WriteAllText(install.Saved,"{\"Con"); for(int i=0;i<2;i++) { p=install.Load(out notice); Require(p.Console=="series-s" && notice.StartsWith("Loaded the previous profile") && notice.Contains(Path.GetFileName(kept().Single())),"a damaged profile: "+notice); }
            install.Save(p); Require(File.ReadAllText(kept().Single())=="{\"Con" && install.Read().Console=="series-s","the damaged profile was lost");
            File.WriteAllText(install.Saved,"[]"); File.Delete(install.Saved+".bak"); p=install.Load(out notice); Require(p.Console==new Profile().Console && notice.StartsWith("Could not load") && kept().Length==2,"a damaged profile without a previous one: "+notice);
            // Held by another program at the start: what it holds is not lost to a profile that was never read.
            File.WriteAllText(install.Saved,twice); using(new FileStream(install.Saved,FileMode.Open,FileAccess.Read,FileShare.None)) p=install.Load(out notice);
            Require(p.Console!="series-s" && notice.StartsWith("Could not load") && kept().Length==2,"a profile that is held: "+notice);
            string said=""; try { install.Save(p); } catch(InvalidOperationException e) { said=e.Message; }
            Require(said==Install.ChangedElsewhere && p.Console=="series-s" && File.ReadAllText(install.Saved)==twice && install.Reread,"a profile that was held is overwritten: "+said);
            install.Save(p); Require(install.Read().Console=="series-s","saving after that");
            // Damaged while this window is open: its settings are the ones left, and the damaged text is kept.
            File.WriteAllText(install.Saved,"{\"later"); p.Console="series-x"; install.Save(p); Require(install.Read().Console=="series-x" && kept().Length==3,"a profile damaged meanwhile");
        }
        /// Launchers that save in the same instant: each is told of the other's change or has it taken in,
        /// and none is overwritten. A hold that was left stops nobody, and one that hangs is not waited for.
        internal static void SameInstant(string root) {
            Directory.CreateDirectory(root); int both=0; string error=null;
            for(int round=0;round<150 && both==0;round++) {
                foreach(string old in Directory.GetFiles(root)) File.Delete(old);
                // Every third round there is no profile yet: a first start in two windows.
                if(round%3!=0) new Install(root).Save(new Profile());
                var gate=new Barrier(2); var saved=new bool[2];
                var threads=Enumerable.Range(0,2).Select(i=>new Thread(()=> {
                    try {
                        var install=new Install(root); var p=install.Read(); if(i==0) p.Resolution="1111x"+round; else p.Refresh="2222"+round;
                        gate.SignalAndWait();
                        try { install.Save(p); saved[i]=true; } catch(InvalidOperationException e) when(e.Message==Install.ChangedElsewhere) { }
                    } catch(Exception e) { error=e.ToString(); try { gate.RemoveParticipant(); } catch(InvalidOperationException) { } }
                })).ToList();
                threads.ForEach(t=>t.Start()); threads.ForEach(t=>t.Join());
                if(saved[0] && saved[1]) both++;
                if(error==null && !saved[0] && !saved[1]) error="neither of two launchers could save";
            }
            Require(error==null,"two launchers saving in the same instant: "+error); Require(both==0,"two launchers that saved in the same instant overwrote each other");
            Require(Directory.GetFiles(root,"*.lock").Length==0,"the hold on the profile was left behind");
            var one=new Install(root); var mine=one.Read(); File.WriteAllText(one.Saved+".lock","left by an older one"); mine.Resolution="1x1"; one.Save(mine);
            Require(one.Read().Resolution=="1x1" && !File.Exists(one.Saved+".lock"),"a hold left behind stops a save");
            using(new FileStream(one.Saved+".lock",FileMode.Create,FileAccess.ReadWrite,FileShare.None)) {
                var took=System.Diagnostics.Stopwatch.StartNew(); string said=""; mine.Resolution="2x2"; try { one.Save(mine); } catch(InvalidOperationException e) { said=e.Message; }
                Require(said==Install.SavingElsewhere && new Install(root).Read().Resolution=="1x1" && took.ElapsedMilliseconds<8000,"a launcher that hangs while it saves: \""+said+"\" after "+took.ElapsedMilliseconds+" ms");
            }
            one.Save(mine); Require(one.Read().Resolution=="2x2","saving once the other is gone");
        }
        static void Tour(string root) {
            var install=new Install(Path.Combine(root,"tour"));
            Directory.CreateDirectory(install.Root);
            var first=UiState.Load(install);
            Require(first.TourDue && first.Tour==0,"a PC that never saw the tour is not offered it");
            // Who is new: nobody's profile yet, or only the one the installer wrote for the graphics card.
            var fresh=new Install(Path.Combine(root,"new")); Directory.CreateDirectory(fresh.Root); var chosen=new Profile();
            Require(Program.FirstRun(fresh,chosen),"a PC without a profile is not a first start");
            fresh.Save(chosen); Require(Program.FirstRun(fresh,chosen),"a profile written by the installer makes a new player an old one");
            Directory.CreateDirectory(fresh.Logs(chosen)); Require(!Program.FirstRun(fresh,chosen),"someone who has played is greeted as new");
            first.Tour=UiState.TourNow; first.Left=40; first.Top=50; first.Width=1300; first.Height=800; first.Maximized=true;
            first.Save(install);
            var again=UiState.Load(install);
            Require(!again.TourDue && again.Left==40 && again.Top==50 && again.Width==1300 && again.Height==800 && again.Maximized && !again.ClassicWindow,
                "the tour seen and the window's place are not remembered");
            // A later tour (a higher number) is offered once more; a damaged file costs only that.
            File.WriteAllText(UiState.FileFor(install),"{\"tour\":"+(UiState.TourNow-1)+",\"classicWindow\":true}");
            var older=UiState.Load(install);
            Require(older.TourDue && older.ClassicWindow,"an older tour number does not bring the new tour");
            File.WriteAllText(UiState.FileFor(install),"{ not json");
            Require(UiState.Load(install).TourDue,"a damaged liveleek-ui.json is not read as a fresh one");
            // The profile file is never touched by it: an older launcher reads the same profile.
            Require(!File.Exists(install.Saved),"remembering the tour wrote the profile");
            var placed=WindowFrame.Placement(again);
            Require(placed.Width>=WindowFrame.MinWidth && placed.Height>=WindowFrame.MinHeight,"the remembered window is smaller than the smallest allowed");
            var nowhere=WindowFrame.Placement(new UiState { Left=-90000, Top=-90000, Width=1300, Height=800 });
            Require(System.Windows.Forms.Screen.AllScreens.Any(s=>s.WorkingArea.IntersectsWith(nowhere)),"a window remembered on a display that is gone opens off screen");
            // The entry that is set by hand is taken from the file, not from what was read at the start.
            again.ClassicWindow=false; File.WriteAllText(UiState.FileFor(install),"{\"tour\":1,\"classicWindow\":true}"); again.Save(install);
            Require(UiState.Load(install).ClassicWindow,"closing the window took back the classic window set by hand");
        }

        /// Where the window opens, on made-up screens.
        static void Windows() {
            var left=new System.Drawing.Rectangle(0,0,1920,1032); var right=new System.Drawing.Rectangle(1920,-200,2560,1392);
            Func<System.Drawing.Rectangle,uint> scale=s=>s==right ? 144u : 96u; Func<uint,int> border=d=>(int)(8*d/96);
            Func<UiState,System.Drawing.Rectangle[],System.Drawing.Rectangle> place=(ui,screens)=>WindowFrame.Placement(ui,screens,screens[0],scale,border);
            Func<System.Drawing.Rectangle,System.Drawing.Rectangle[],bool> reachable=(w,screens)=>screens.Any(s=>{ var bar=System.Drawing.Rectangle.Intersect(new System.Drawing.Rectangle(w.Left,w.Top,w.Width,40),s); return bar.Width>=160 && bar.Height>=20; });
            var both=new[]{left,right}; var one=new[]{left};
            var kept=place(new UiState { Left=2100, Top=-100, Width=1900, Height=1200 },both);
            Require(kept==new System.Drawing.Rectangle(2100,-100,1900,1200),"a window on the second screen does not come back where it was: "+kept);
            // The second screen gone, one above gone, a size typed by hand, a screen smaller than the least size.
            Require(reachable(place(new UiState { Left=2100, Top=-100, Width=1900, Height=1200 },one),one),"a window of a screen that is gone cannot be reached");
            Require(reachable(place(new UiState { Left=300, Top=-700, Width=1300, Height=900 },one),one),"a window whose title bar was on a screen above cannot be moved");
            var tiny=place(new UiState { Left=100, Top=100, Width=200, Height=100 },one);
            Require(tiny.Width>=WindowFrame.MinWidth && tiny.Height>=WindowFrame.MinHeight,"a size typed by hand is smaller than the smallest");
            var small=new[]{ new System.Drawing.Rectangle(0,0,800,500) };
            var fits=place(new UiState { Left=0, Top=0, Width=1300, Height=900 },small);
            Require(fits.Width<=800+16 && fits.Height<=500+8,"on a small screen the window is larger than it");
            // The screen has fewer pixels now: the buttons at the right end of the title bar are on it.
            foreach(int x in new[]{ 1000, 1740 }) {
                var shrunk=place(new UiState { Left=x, Top=100, Width=1500, Height=900 },one);
                Require(shrunk.Right-8<=1920 && shrunk.Left>=-8,"the close button is off the screen: "+shrunk);
            }
            var across=place(new UiState { Left=1200, Top=50, Width=1500, Height=900 },both);
            Require(across.X==1200 && across.Width==1500,"a window across two screens was moved: "+across);
            // Mostly on the right: that screen's size decides, not the left one's.
            var most=place(new UiState { Left=1800, Top=0, Width=2500, Height=1100 },both);
            Require(most.Width==2500,"a window mostly on a large screen was cut to the size of a small one");
        }

        static void Switches(Install install,Profile ready) {
            Require(install.Check(ready)==null,"the test profile cannot start");
            var kept=new Dictionary<string,string>(ready.Advanced,StringComparer.OrdinalIgnoreCase);
            try {
                Require(Quick.All.Select(q=>q.Key).Distinct(StringComparer.OrdinalIgnoreCase).Count()==Quick.All.Length,"a variable has two switches");
                var fresh=new Profile();
                foreach(var quick in Quick.All) {
                    string key=quick.Key;
                    Require(Regex.IsMatch(key,@"^LARP_[A-Z0-9_]+$"),key+" is not a name the launcher passes on");
                    Require(install.EnvFields.Any(f=>f.Key==key),key+" is not in the catalog (Advanced would not list it)");
                    Require(!install.Managed(key),key+" is decided by a launch setting, so a switch could not change it");
                    Require(quick.Values.Count(v=>v.Length==0)==1,key+" needs exactly one choice that leaves the runtime's default");
                    Require(quick.Values.Length==quick.Same.Length && (quick.Switch ? quick.Values.Length==2 : quick.Names.Length==quick.Values.Length),key+" has uneven choices");
                    // A fresh profile shows every one at the runtime's default.
                    int start=quick.Read(fresh);
                    Require(start>=0 && (quick.Values[start].Length==0 || Profile.AddedDefaults.Any(d=>d.Key==key && d.Value==quick.Values[start])),key+" does not start at the runtime's default, or at Liveleek's own");
                    ready.Advanced.Remove(key);
                    var inherited=install.StartInfo(ready).EnvironmentVariables;
                    string before=inherited.ContainsKey(key) ? inherited[key] : null;
                    for(int choice=0;choice<quick.Values.Length;choice++) {
                        quick.Write(ready,choice);
                        string wanted=quick.Values[choice];
                        var env=install.StartInfo(ready).EnvironmentVariables;
                        string got=env.ContainsKey(key) ? env[key] : null;
                        if(wanted.Length==0) Require(!ready.Advanced.ContainsKey(key) && got==before,key+": the default choice leaves the variable set");
                        else Require(ready.Advanced[key]==wanted && got==wanted,key+"="+wanted+" does not reach the game");
                        Require(quick.Read(ready)==choice,key+"="+wanted+" is read back as another choice");
                        // Spellings the runtime reads the same way, as an older profile may hold.
                        foreach(string same in quick.Same[choice]) {
                            ready.Advanced[key]=same;
                            Require(quick.Read(ready)==choice,key+"="+same+" is not shown as the choice it means");
                            ready.Advanced[key]=same.ToUpperInvariant()+" ";
                            Require(quick.Read(ready)==choice,key+": case and spaces change the choice");
                        }
                    }
                    // A value no choice stands for is shown as it is and kept.
                    ready.Advanced[key]="7.25-custom";
                    Require(quick.Read(ready)==-1 && quick.Raw(ready)=="7.25-custom",key+": a hand-typed value is taken for a choice");
                    ready.Advanced.Remove(key);
                }
                // A profile written by an older launcher: the switches show what it holds.
                var old=new JsonCodec().Deserialize<Profile>("{\"Game\":\"Game Folder\",\"Advanced\":{\"LARP_HDR\":\"1\",\"LARP_ANISO\":\"16\",\"LARP_DPI_AWARE\":\"off\",\"LARP_VRAM_RESERVE_MB\":\"768\",\"LARP_CUSTOM_THING\":\"x\"}}");
                Func<string,Quick> of=k=>Quick.All.Single(q=>q.Key==k);
                Require(of("LARP_HDR").Read(old)==1 && of("LARP_ANISO").Names[of("LARP_ANISO").Read(old)]=="16x" && of("LARP_DPI_AWARE").Read(old)==0 &&
                    of("LARP_VRAM_RESERVE_MB").Read(old)==-1 && old.Advanced["LARP_CUSTOM_THING"]=="x","an older profile's variables are not shown as they are");
                // Asking Windows to stop the driver's work is on Advanced only, so the switch stands for neither.
                foreach(string stop in new[]{ "0","off" }) { old.Advanced["LARP_D3D12_BACKGROUND"]=stop; Require(of("LARP_D3D12_BACKGROUND").Read(old)==-1,"the driver's work stopped ("+stop+") is shown as a choice of the switch"); }
                // 1.3.58: unset is 16x, and only 2, 4, 8 and 16 are not the game's own; the game's own
                // sharpness while upscaling is honoured unless it is switched off.
                Func<string,string,int> reads=(key,value)=>{ var p=new Profile(); if(value!=null) p.Advanced[key]=value; return of(key).Read(p); };
                Require(of("LARP_ANISO").Names[reads("LARP_ANISO",null)]=="16x" && new[]{"0","off","1"}.All(v=>of("LARP_ANISO").Names[reads("LARP_ANISO",v)]=="The game's own") &&
                    new[]{"2","4","8"}.All(v=>of("LARP_ANISO").Names[reads("LARP_ANISO",v)]==v+"x"),"texture filtering does not say what the runtime does");
                Require(of("LARP_TITLE_MIP_BIAS").Switch && reads("LARP_TITLE_MIP_BIAS",null)==1 && of("LARP_TITLE_MIP_BIAS").Values[0]=="0" && of("LARP_TITLE_MIP_BIAS").Values[1]=="","the game's texture detail is not on until switched off");
                Require(!Quick.All.Any(q=>q.Key=="LARP_MIP_BIAS") && install.EnvFields.Any(f=>f.Key=="LARP_MIP_BIAS"),"the extra texture bias belongs on Advanced only");
                // The player's name: the same limits the runtime applies, and it is a catalog variable.
                Require(install.EnvFields.Any(f=>f.Key==Launcher.NameKey) && !install.Managed(Launcher.NameKey),"the player name's variable is not one the launcher passes on");
                // One row for each variable: a second one shows the same setting twice in Advanced.
                var twice=install.EnvFields.GroupBy(f=>f.Key,StringComparer.OrdinalIgnoreCase).Where(g=>g.Count()>1).Select(g=>g.Key).ToList();
                Require(twice.Count==0,"variables listed twice: "+String.Join(", ",twice));
                foreach(var row in new[]{("LARP_CLOSE_MESSAGE","0|1"),("LARP_OWN_WINDOW_CLOSE","0|1"),("LARP_TITLE_MIP_BIAS","0|1"),("LARP_ANISO","2|4|8|16|0"),("LARP_DLSS_INIT","thread|sync"),("LARP_D3D12_BACKGROUND","0|1|steady|spare|hold"),("LARP_CPU_LINE","0"),("LARP_SHADER_BYTES","keep"),("LARP_LIST_HOIST","0|1"),("LARP_LIST_ADDR","0|1"),("LARP_LIST_LOOPS","0|1")})
                    Require(install.EnvFields.Any(f=>f.Key==row.Item1 && String.Join("|",f.Choices.Select(c=>c.Trim()))==row.Item2) && !install.Managed(row.Item1),row.Item1+" is not in the catalog as the runtime takes it");
                // Whether the runtime takes a name is read from the runtime itself.
                var told=new Install(Path.Combine(install.Root,"runtime-name"));
                Require(Launcher.RuntimeReadsName(told)==null,"a runtime that is not there");
                Directory.CreateDirectory(Path.GetDirectoryName(told.Runtime)); File.WriteAllText(told.Runtime,"MZ LARP_ANISO inert");
                Require(Launcher.RuntimeReadsName(told)==false,"a runtime without the player name was taken for one with it");
                File.WriteAllText(told.Runtime,"MZ LARP_ANISOLARP_GAMERTAGLARP_HDR inert");
                Require(Launcher.RuntimeReadsName(told)==true,"a runtime with the player name was not recognised");
                Require(Launcher.CleanPlayerName("  Vice  City 86 ")=="Vice City 86" && Launcher.CleanPlayerName(" ")=="" && Launcher.CleanPlayerName(null)=="" &&
                    Launcher.CleanPlayerName("A")=="A" && Launcher.CleanPlayerName("Abcdefghijklmno")=="Abcdefghijklmno" && Launcher.CleanPlayerName("x_y-z")=="x_y-z","a good player name is changed or refused");
                foreach(string bad in new[]{"Abcdefghijklmnop","9lives","-dash","na;me","na\"me","Zoë","a\tb%PATH%"}) {
                    bool refused=false;
                    try { Launcher.CleanPlayerName(bad); } catch(ArgumentException) { refused=true; }
                    Require(refused,"the player name "+bad+" is accepted");
                }
                // A name the game refuses can stand in a profile (Advanced, or an edit by hand): it
                // is not passed on, to the game or to a mod.
                ready.Advanced[Launcher.NameKey]="9 lives";
                Require(!install.StartInfo(ready).EnvironmentVariables.ContainsKey(Launcher.NameKey) && Launcher.UsableName(ready)==null,"a player name the game refuses is passed on");
                ready.Advanced[Launcher.NameKey]="Vice City 86";
                Require(install.StartInfo(ready).EnvironmentVariables[Launcher.NameKey]=="Vice City 86","the player name does not reach the game");
            } finally {
                ready.Advanced.Clear();
                foreach(var pair in kept) ready.Advanced[pair.Key]=pair.Value;
            }
        }

        static void Headers() {
            var when=new DateTime(2026,11,30,21,4,5,DateTimeKind.Utc);
            var slot=SaveSearch.ReadHeader(SaveSamples.Header("Night Shift",37.62,2,when),"SARC0002~0A1B2C3D");
            Require(slot!=null && slot.Label=="Night Shift" && slot.Story==37.6 && slot.Slot==2 && !slot.Auto && slot.SavedUtc==when && slot.Problem==null,"a plain save's header is misread");
            var auto=SaveSearch.ReadHeader(SaveSamples.Header("Harbour Run",52.47,0,when,true),"SARC0015~0A1B2C3D");
            Require(auto!=null && auto.Auto && auto.Label=="Harbour Run" && auto.Story==52.5 && auto.Slot==15,"an autosave's header is misread");
            foreach(double story in new[]{0.0,0.4,19.8,99.6,100.0})
                Require(SaveSearch.ReadHeader(SaveSamples.Header("x",story,1,when),"SARC0001").Story==Math.Round((double)(float)story,1),"story progress "+story+" is misread");
            // The header keeps the progress twice; if the two disagree neither is shown.
            var torn=SaveSamples.Header("Open Road",30.69,3,when);
            BitConverter.GetBytes(81.5f).CopyTo(torn,0x158);
            var doubt=SaveSearch.ReadHeader(torn,"SARC0003");
            Require(doubt!=null && doubt.Story==null && doubt.Label=="Open Road" && doubt.Problem!=null && doubt.Problem.Contains("progress"),"a progress the header contradicts is shown");
            var mad=SaveSamples.Header("Open Road",30.69,3,when);
            BitConverter.GetBytes(Single.NaN).CopyTo(mad,0x158);
            Require(SaveSearch.ReadHeader(mad,"SARC0003").Story==null,"a progress that is not a number is shown");
            var undated=SaveSamples.Header("Open Road",30.69,3,when);
            BitConverter.GetBytes(12UL).CopyTo(undated,0x20);
            var noDate=SaveSearch.ReadHeader(undated,"SARC0003");
            Require(noDate.SavedUtc==null && noDate.Story==30.7 && noDate.Problem.Contains("date"),"an impossible date is shown");
            var unnamed=SaveSamples.Header("",12,1,when);
            Require(SaveSearch.ReadHeader(unnamed,"SARC0001").Label==null,"an empty mission name is shown");
            // Not a story save: nothing is made up.
            var other=SaveSamples.Header("Night Shift",37.62,2,when);
            other[0]=(byte)'X';
            Require(SaveSearch.ReadHeader(other,"SARC0002")==null,"a file with another signature is read as a save");
            var kind=SaveSamples.Header("Night Shift",37.62,2,when);
            BitConverter.GetBytes(7u).CopyTo(kind,8);
            Require(SaveSearch.ReadHeader(kind,"SARC0002")==null,"another kind of save is read as a story save");
            Require(SaveSearch.ReadHeader(new byte[64],"SARC0002")==null && SaveSearch.ReadHeader(null,"SARC0002")==null && SaveSearch.ReadHeader(new byte[4096],"SARC0002")==null,"filler is read as a save");
            var noise=new byte[4096];
            new Random(58).NextBytes(noise);
            Require(SaveSearch.ReadHeader(noise,"SARC0002")==null,"noise is read as a save");
        }

        static void Search(string root) {
            string own=Path.Combine(root,"Liveleek","data"), drive=Path.Combine(root,"drive");
            string local=Path.Combine(root,"AppData","Local"), roaming=Path.Combine(root,"AppData","Roaming"), low=Path.Combine(root,"AppData","LocalLow");
            var appData=new[]{ local, roaming, low };
            var day=new DateTime(2026,12,20,18,30,0,DateTimeKind.Utc);
            SaveSamples.Build(own,SaveSearch.Title,day.AddDays(-30),("First Light",4.0));
            // Builds at their documented default folders, one with a second data profile.
            SaveSamples.Build(Path.Combine(local,"victory","data"),SaveSearch.Title,day,("Harbour Run",52.47),("Night Shift",37.62),("Open Road",30.69));
            SaveSamples.Build(Path.Combine(local,"victory","data-profile2"),SaveSearch.Title,day.AddDays(-5),("First Light",2.0));
            SaveSamples.Build(Path.Combine(roaming,"app.skuza.vodka","data"),SaveSearch.Title,day.AddDays(-1),("Night Shift",40.0));
            SaveSamples.Build(Path.Combine(low,"darner","data"),SaveSearch.Title,day.AddDays(-9),("Open Road",12.0));
            // A launcher told to keep its data somewhere else (paths.dataDir), and one whose
            // setting is not a full path, which is not followed.
            string chosen=Path.Combine(root,"elsewhere","tequila-data");
            SaveSamples.Build(chosen,SaveSearch.Title,day.AddDays(-4),("Harbour Run",21.0));
            Directory.CreateDirectory(Path.Combine(roaming,"app.tequila.launcher"));
            File.WriteAllText(Path.Combine(roaming,"app.tequila.launcher","launcher-config.json"),"{\"paths\":{\"dataDir\":"+System.Text.Json.JsonSerializer.Serialize(chosen)+"}}");
            File.WriteAllText(Path.Combine(roaming,"app.skuza.vodka","launcher-config.json"),"{\"paths\":{\"dataDir\":\"data\"}}");
            // A build this launcher has no name for, which follows the common rule all the same.
            SaveSamples.Build(Path.Combine(local,"somefork","data"),SaveSearch.Title,day.AddDays(-6),("Open Road",33.0));
            // Beside installs: named by its program, with a second profile, under another title folder.
            string vodka=Path.Combine(drive,"Games","Vodka");
            SaveSamples.Build(Path.Combine(vodka,"data"),SaveSearch.Title,day.AddDays(-2),("Night Shift",41.0));
            File.WriteAllText(Path.Combine(vodka,"vodka.exe"),"inert test file");
            string darner=Path.Combine(drive,"Tools","Darner");
            SaveSamples.Build(Path.Combine(darner,"data"),SaveSearch.Title,day.AddDays(-9),("Open Road",12.0));
            SaveSamples.Build(Path.Combine(darner,"data",SaveSearch.Title,"profiles"),"2",day.AddDays(-11),("First Light",3.0));
            Directory.CreateDirectory(Path.Combine(darner,"bin")); File.WriteAllText(Path.Combine(darner,"bin","darner.exe"),"inert test file");
            string bare=Path.Combine(drive,"old-runtime");
            SaveSamples.Build(Path.Combine(bare,"data"),"00000000",day.AddDays(-40),("First Light",1.0));
            Directory.CreateDirectory(Path.Combine(bare,"bin")); File.WriteAllText(Path.Combine(bare,"bin","larp.exe"),"inert test file");
            // Not saves: an empty data folder, a data folder of something else, one too deep.
            Directory.CreateDirectory(Path.Combine(drive,"Games","Empty","data",SaveSearch.Title,"saves"));
            Directory.CreateDirectory(Path.Combine(drive,"Photos","data","2024"));
            SaveSamples.Build(Path.Combine(drive,"a","b","c","d","e","f","data"),SaveSearch.Title,day,("Too deep",9.0));
            // An older version of the autosave beside the newest, and a newer one never finished.
            string stale=SaveSamples.Write(Path.Combine(local,"victory","data",SaveSearch.Title),"SARC0015",1,SaveSamples.Header("Stale",1.0,0,day.AddDays(-90),true));
            Directory.CreateDirectory(Path.Combine(Path.GetDirectoryName(stale),"v9"));

            int told=0;
            var found=SaveSearch.Find(own,"",SaveSearch.Title,true,TimeSpan.FromSeconds(30),CancellationToken.None,r=>told++,new[]{drive},appData);
            Func<string,SaveSet> at=folder=>found.Sets.SingleOrDefault(s=>String.Equals(s.Folder,folder,StringComparison.OrdinalIgnoreCase));
            Require(!found.TimedOut && told>0 && found.Sets.Count==11,"the search found "+found.Sets.Count+" sets of saves, not 11");
            Require(found.Sets[0].Own && found.Sets[0].Build=="Liveleek" && found.Sets.Count(s=>s.Own)==1,"Liveleek's own saves are not listed first, once");
            var fork=at(Path.Combine(local,"victory","data",SaveSearch.Title));
            Require(fork!=null && fork.Build.StartsWith("VIctory") && fork.Found=="Its default data folder" && fork.Slots.Count==3 && fork.HasStorage && fork.InPlace && !fork.Own,
                "a build at its default folder is not found and named");
            Require(fork.Slots[0].Newest && fork.Slots[0].Auto && fork.Slots[0].Label=="Harbour Run" && fork.Slots[0].Story==52.5 && fork.Slots.Count(s=>s.Newest)==1,
                "the newest complete version of a save is not the one read");
            Require(fork.LastPlayedUtc==day && fork.Slots[1].Label=="Night Shift" && fork.Slots[2].Label=="Open Road","saves are not listed newest first");
            Require(at(Path.Combine(local,"victory","data-profile2",SaveSearch.Title)).Build.Contains("profile 2"),"a build's second data profile is not found");
            Require(at(Path.Combine(roaming,"app.skuza.vodka","data",SaveSearch.Title)).Build=="Vodka" && at(Path.Combine(low,"darner","data",SaveSearch.Title)).Build=="Darner",
                "builds in Roaming and LocalLow are not found");
            var told2=at(Path.Combine(chosen,SaveSearch.Title));
            Require(told2!=null && told2.Build=="Tequila" && told2.Found=="The data folder chosen in its launcher","a data folder chosen in another launcher is not followed");
            var unknown=at(Path.Combine(local,"somefork","data",SaveSearch.Title));
            Require(unknown!=null && unknown.Build=="Unknown build (somefork)","a build without a name here is not found by the common rule");
            var beside=at(Path.Combine(vodka,"data",SaveSearch.Title));
            Require(beside!=null && beside.Build.StartsWith("Vodka") && beside.Found=="Beside an install" && beside.InPlace,"a build beside its install is not named by its program");
            var second=at(Path.Combine(darner,"data",SaveSearch.Title,"profiles","2"));
            Require(at(Path.Combine(darner,"data",SaveSearch.Title)).Build.StartsWith("Darner") && second!=null && second.Build.Contains("profile 2") && !second.InPlace,
                "a second profile is not listed apart, as copy only");
            var plain=at(Path.Combine(bare,"data","00000000"));
            Require(plain!=null && plain.Build.Contains("larp.exe") && !plain.InPlace,"saves under another title folder are offered for use in place");
            Require(!found.Sets.Any(s=>s.Folder.Contains("Empty") || s.Folder.Contains("Photos") || s.Slots.Any(x=>x.Label=="Too deep" || x.Label=="Stale")),"something that is not a current save is listed");
            Require(found.Sets.Select(s=>s.Id).Distinct().Count()==found.Sets.Count,"two sets share an id");
            // The quick pass (no walk of the drives), the game's own folder, a search called off
            // and one out of time.
            var quick=SaveSearch.Find(own,"",SaveSearch.Title,false,TimeSpan.FromSeconds(30),CancellationToken.None,null,new[]{drive},appData);
            Require(quick.Sets.Count==7,"the quick pass found "+quick.Sets.Count+" sets, not the 7 outside the drives");
            var game=SaveSearch.Find(own,vodka,SaveSearch.Title,false,TimeSpan.FromSeconds(30),CancellationToken.None,null,new[]{drive},appData);
            Require(game.Sets.Count==8 && game.Sets.Any(s=>s.Found=="Beside the game"),"saves in the game's own folder are not found");
            using(var stop=new CancellationTokenSource()) {
                stop.Cancel();
                Require(SaveSearch.Find(own,"",SaveSearch.Title,true,TimeSpan.FromSeconds(30),stop.Token,null,new[]{drive},appData).Sets.Count<=7,"a search called off went on to the drives");
            }
            Require(SaveSearch.Find(own,"",SaveSearch.Title,true,TimeSpan.Zero,CancellationToken.None,null,new[]{drive},appData).TimedOut,"a search out of time does not say so");
        }
    }
}
