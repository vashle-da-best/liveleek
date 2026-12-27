using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.Json;
using System.Text.RegularExpressions;
using LiveleekHardware;

namespace Liveleek {
    /// 1.3.58: every setting does what its row says. No part of it starts the game or the runtime.
    internal static class FeatureTests {
        static void Require(bool condition,string message) { if(!condition) throw new Exception("Settings test: "+message+"."); }
        static bool Refused(Action action) { try { action(); return false; } catch(InvalidOperationException) { return true; } }
        static IDictionary<string,string> Env(Install install,Profile p) { return install.StartInfo(p).Environment; }
        static string Of(IDictionary<string,string> env,string key) { string value; return env.TryGetValue(key,out value) ? value : null; }

        /// What was checked, for the report.
        internal static string Run(Install packaged,string folder) {
            string root=Path.Combine(folder,"features-"+Guid.NewGuid().ToString("N"));
            var screen=Install.ScreenRefresh; var card=Install.CardMiB; var screens=Install.Screens;
            // Variables of this PC would decide what is tested here.
            var windows=new[]{Install.LimitKey,Install.ThreadsKey}.ToDictionary(k=>k,k=>Environment.GetEnvironmentVariable(k));
            try {
                foreach(string key in windows.Keys) Environment.SetEnvironmentVariable(key,null);
                int real=Install.ScreenRefresh(null), memory=Install.CardMiB();
                Require(real>=0 && real<=1000 && memory>=0,"this PC's screen or card is not read ("+real+" Hz, "+memory+" MB)");
                Install.ScreenRefresh=device=>144; Install.CardMiB=()=>12282;
                var install=new Install(root);
                Directory.CreateDirectory(install.Shaders);
                File.WriteAllText(install.Runtime,"inert"); File.WriteAllText(Path.Combine(install.Shaders,"test.dxil"),"inert");
                Func<Profile> ready=()=>new Profile { Game="Game" };
                string exe=install.GameExe(ready());
                Directory.CreateDirectory(Path.GetDirectoryName(exe)); File.WriteAllText(exe,"inert");
                foreach(string dll in new[]{"nvngx_dlss.dll","nvngx_dlssg.dll","nvngx_dlssd.dll"}) { Directory.CreateDirectory(install.Full("bin/dlss")); File.WriteAllText(Path.Combine(install.Full("bin/dlss"),dll),"inert"); }
                Require(install.Check(ready())==null,"the test profile cannot start: "+install.Check(ready()));
                File.Move(install.Runtime,install.Runtime+".gone"); Require(install.Check(ready())==Install.RuntimeGone,"a missing larp.exe is not said"); File.Move(install.Runtime+".gone",install.Runtime);
                Limit(install,ready);
                ChosenScreen(install,ready);
                Memory(install,ready);
                Preset(install,ready);
                Async(install,ready);
                Cleaning(root);
                Rows(install,ready);
                return "PASS (1.3.58): "+checks+" frame-rate limits with frame generation, video memory by card, texture brake, DLSS preset by quality, asynchronous compute, saved profiles cleaned once, home page figures. This PC: "+real+" Hz, "+memory+" MB."+
                    Environment.NewLine+Readers(packaged,install,ready);
            } finally {
                Install.ScreenRefresh=screen; Install.CardMiB=card; Install.Screens=screens;
                foreach(var pair in windows) Environment.SetEnvironmentVariable(pair.Key,pair.Value);
                if(Directory.Exists(root)) Directory.Delete(root,true);
            }
        }

        static int checks;
        static void Limit(Install install,Func<Profile> ready) {
            Func<string,string,string,string,Profile> made=(up,fg,gen,cap)=>{ var p=ready(); p.Upscaler=up; p.FrameGen=fg; p.Generator=gen; p.TitleCap="Title default"; if(cap!=null) p.Advanced[Install.LimitKey]=cap; return p; };
            // No limit: nothing is sent, and the factor is the one chosen.
            foreach(string none in new[]{null,"off","0","none"}) {
                var env=Env(install,made("dlss","4x","dlss",none));
                Require(Of(env,"LARP_FRAME_GENERATION")=="4x" && Of(env,Install.LimitKey)==none && Install.Plan(made("dlss","4x","dlss",none)).Limit==0,"without a limit frame generation changes");
            }
            // The limit is on shown pictures, so the game itself gets it over the factor: never under 30.
            foreach(string gen in new[]{"dlss","fsr","mvfg","ditto"}) foreach(string fg in new[]{"off","2x","3x","4x","5x","6x"}) foreach(string cap in new[]{"30","45","59.94","60","90","99","120","144","165","180","200","240","360","auto"}) {
                var p=made("dlss",fg,gen,cap);
                var env=Env(install,p);
                double limit=cap=="auto" ? 138.24 : Double.Parse(cap,System.Globalization.CultureInfo.InvariantCulture);
                string sent=Of(env,"LARP_FRAME_GENERATION");
                int factor=sent=="off" ? 1 : Int32.Parse(sent.TrimEnd('x')), chosen=fg=="off" ? 1 : Int32.Parse(fg.TrimEnd('x'));
                Require(Of(env,Install.LimitKey)==cap,"the limit "+cap+" is not sent as chosen");
                Require(limit/factor>=30 && factor<=chosen,"limit "+cap+" with "+fg+" leaves the game "+limit/factor);
                Require(factor==chosen || limit/(factor+1)<30,"limit "+cap+" with "+fg+" is lowered further than needed, to "+factor);
                Require(Install.Plan(p).Game>=30,"the plan holds the game under 30");
                checks++;
            }
            var plan=Install.Plan(made("dlss","4x","dlss","60"));
            Require(plan.FrameGen=="2x" && plan.Game==30 && plan.Lowered && Install.LimitNote(made("dlss","4x","dlss","60")).Contains("from 4x to 2x"),"60 with 4x is not 2x at 30, or not said");
            Require(Install.LimitNote(made("dlss","2x","dlss","30")).Contains("2x to off"),"30 with 2x does not say that frame generation goes off");
            Require(Of(Env(install,made("off","4x","dlss","60")),"LARP_FRAME_GENERATION")=="2x","an upscaler chosen in the F10 menu would bring 4x back under a limit of 60");
            // Another screen: the plan goes by its rate, and the runtime, which follows the window, still gets "auto".
            Install.ScreenRefresh=device=>device==null ? 60 : 120;
            var other=Install.Plan(made("dlss","3x","dlss","auto"),"auto",@"\\.\DISPLAY2");
            Require(other.Cap=="auto" && other.Limit==116 && other.FrameGen=="3x","just under the screen's rate goes by the primary screen, or no longer follows the window");
            Require(Install.Plan(made("dlss","3x","dlss","auto"),"auto",null).FrameGen=="off","59 pictures at 2x leave the game under 30");
            Install.ScreenRefresh=device=>0;
            Require(Install.Plan(made("dlss","3x","dlss","auto"),"auto",null).Cap=="auto","an unknown screen loses the limit");
            Install.ScreenRefresh=device=>144;
            // The home page says what is really used.
            var home=made("dlss","4x","dlss","60"); home.Refresh="165"; home.MaxFps="120";
            Require(Install.RateLine(home)=="Game 30 · limit 60" && Install.RenderingLine(home)=="DLSS / 2x","the home page shows another rate: "+Install.RateLine(home)+", "+Install.RenderingLine(home));
            home=made("off","4x","dlss",null); home.TitleCap="60"; home.Refresh="165";
            Require(Install.RateLine(home)=="Game up to 60" && Install.RenderingLine(home)=="OFF / Off","the home page shows a rate nothing holds");
            Require(Install.RateLine(made("dlss","2x","dlss","0"))=="Game default · no limit","the home page names a limit that is not there");
            Require(!Env(install,home).ContainsKey("LARP_HOST_FRAME_RATE"),"the variable without a reader is still sent");
            // Typed on Advanced.
            foreach(string bad in new[]{"20","29","361","999","abc"}) Require(Refused(()=>install.RefuseVariable(home,Install.LimitKey,bad)),"the limit "+bad+" is saved, and the game would ignore it");
            foreach(string good in new[]{"30","360","59.94","auto","OFF",""}) Require(!Refused(()=>install.RefuseVariable(home,Install.LimitKey,good)),"the limit "+good+" is refused");
        }
        /// The game asks about HDR before its window is on the chosen screen: the runtime is told which one that will be.
        static void ChosenScreen(Install install,Func<Profile> ready) {
            var real=Install.Screens;
            string outside=Environment.GetEnvironmentVariable(Install.ScreenKey);
            try {
                Environment.SetEnvironmentVariable(Install.ScreenKey,@"\\.\DISPLAY9");
                Install.Screens=()=>new[]{(@"\\.\DISPLAY1",false),(@"\\.\DISPLAY2",true),(@"\\.\DISPLAY3",false)};
                foreach(var row in new[]{("Primary",@"\\.\DISPLAY2"),(@"\\.\DISPLAY2",@"\\.\DISPLAY2"),(@"\\.\DISPLAY1",@"\\.\DISPLAY1"),(@"\\.\DISPLAY3",@"\\.\DISPLAY3"),(@"\\.\DISPLAY7",@"\\.\DISPLAY2")}) {
                    var p=ready(); p.Monitor=row.Item1; p.Advanced[Install.LimitKey]="auto";
                    Require(Of(Env(install,p),Install.ScreenKey)==row.Item2,"with "+row.Item1+" chosen the runtime is told "+Of(Env(install,p),Install.ScreenKey));
                    Require(Of(Env(install,p),Install.LimitKey)=="auto","the limit under the screen's rate is fixed on "+row.Item1);
                }
                Require(install.Managed(Install.ScreenKey),"the screen can be set beside Display");
                Install.Screens=()=>new (string,bool)[0];
                Require(Of(Env(install,ready()),Install.ScreenKey)==null,"a screen is named where there is none");
            } finally { Install.Screens=real; Environment.SetEnvironmentVariable(Install.ScreenKey,outside); }
        }
        static void Memory(Install install,Func<Profile> ready) {
            foreach(var row in new[]{(0,"900"),(8188,"900"),(12282,"900"),(14335,"900"),(14336,"small"),(16376,"small"),(24564,"small")}) {
                Install.CardMiB=()=>row.Item1;
                var p=ready(); p.SmallVramMargin=true;
                Require(Of(Env(install,p),"LARP_VRAM_MARGIN_MB")==row.Item2,"Use more VRAM sends the wrong margin for a card of "+row.Item1+" MB");
                Require(Install.VramNote().Contains(row.Item2=="900" ? "900 MB" : "3%") && Install.VramNote().Contains("does not raise the frame rate"),"Use more VRAM does not say what it does");
                p.SmallVramMargin=false;
                Require(!p.Advanced.ContainsKey("LARP_VRAM_MARGIN_MB") && Of(Env(install,p),"LARP_VRAM_MARGIN_MB")==Environment.GetEnvironmentVariable("LARP_VRAM_MARGIN_MB"),"a margin is sent with the switch off");
            }
            Install.CardMiB=()=>12282;
            foreach(var row in new[]{("On","on",true),("Off","off",false),("Automatic","auto",true)}) {
                var p=ready(); p.TextureBrake=row.Item1;
                var again=new JsonCodec().Deserialize<Profile>(new JsonCodec().Serialize(p));
                Require(Of(Env(install,p),"LARP_TEXTURE_PRESSURE")==row.Item2 && again.TextureBrake==row.Item1 && again.TexturePressure==row.Item3,"the texture brake "+row.Item1+" is not kept or not sent");
            }
            // The wizard: on up to 12 GB, left to the runtime above; never off.
            foreach(var gpu in new[]{("NVIDIA GeForce RTX 5070",12288,"On"),("NVIDIA GeForce RTX 5080",16384,"Automatic"),("NVIDIA GeForce RTX 4090",24576,"Automatic"),("AMD Radeon RX 7900 XTX",24576,"Automatic"),("NVIDIA GeForce RTX 2060",6144,"On")}) {
                var hw=HardwareAdvisor.Classify(gpu.Item1,gpu.Item2,true,gpu.Item2,"AMD Ryzen 7 9800X3D",16,64,2560,1440,165,true);
                foreach(var preset in HardwareAdvisor.Recommend(hw).Presets) {
                    var p=Written(preset,hw);
                    Require(p.TextureBrake==gpu.Item3,"the wizard sets the texture brake to "+p.TextureBrake+" on "+gpu.Item1);
                    Require(!p.Advanced.ContainsKey("LARP_XMA_PRIORITY") && !Profile.Unread.Any(p.Advanced.ContainsKey) && p.DefaultsAdded==Profile.CleanedSet,"the wizard still writes a dead variable or takes the sound protection away");
                }
            }
            Require(!new Profile().Advanced.ContainsKey("LARP_XMA_PRIORITY") && !Profile.Unread.Any(new Profile().Advanced.ContainsKey),"a new profile takes the sound protection away, or writes a dead variable");
        }
        static Profile Written(TargetPreset preset,HardwareSnapshot hw) {
            return new JsonCodec().Deserialize<Profile>(HardwareAdvisor.SerializeProfileJson(new WizardSelection { Preset=preset, FrameGen=new FrameGenChoice { FrameGen="off", Generator="dlss", Multiplier=1 } },hw,"Game"));
        }
        static void Preset(Install install,Func<Profile> ready) {
            foreach(var row in new[]{("native","K"),("ultra quality","K"),("quality","K"),("balanced","K"),("performance","M"),("ultra performance","L")}) {
                var p=ready(); p.Quality=row.Item1;
                Require(p.DlssPreset==Install.AutomaticPreset && Of(Env(install,p),"LARP_DLSS_PRESET")==row.Item2,"the automatic DLSS preset for "+row.Item1+" is not "+row.Item2);
                foreach(string own in new[]{"J","K","L","M"}) { p.DlssPreset=own; Require(Of(Env(install,p),"LARP_DLSS_PRESET")==own,"a chosen DLSS preset is replaced"); }
                p.DlssPreset=""; Require(Of(Env(install,p),"LARP_DLSS_PRESET")=="M","a blank DLSS preset is not the runtime's M");
            }
            var rr=ready(); Require(!Install.PresetNote(rr).StartsWith("Not used"),"the preset counts as unused");
            rr.RayReconstruction=true; Require(Install.PresetNote(rr).StartsWith("Not used while DLSS Ray Reconstruction is on"),"the preset row does not say that Ray Reconstruction has its own");
        }
        static void Async(Install install,Func<Profile> ready) {
            Require(Install.RecordingThreads(null,16)==8 && Install.RecordingThreads(null,6)==5 && Install.RecordingThreads("5",16)==5 && Install.RecordingThreads("7",4)==7 && Install.RecordingThreads("99",16)==5,"the number of recording threads is not the runtime's");
            var p=ready(); p.Advanced[Install.ThreadsKey]="8";
            Require(Refused(()=>Install.RefuseSetting(p,Install.AsyncComputeKey,"on")) && !Refused(()=>Install.RefuseSetting(p,Install.AsyncComputeKey,"off")) && !Refused(()=>Install.RefuseSetting(p,"reflex","on")),"asynchronous compute can be switched on with 8 recording threads, or something else is refused");
            p.Advanced[Install.ThreadsKey]="5";
            Require(!Refused(()=>Install.RefuseSetting(p,Install.AsyncComputeKey,"on")),"asynchronous compute is refused with 5 recording threads");
            string ini=install.SettingsFile(p);
            var field=install.GameFields.Single(f=>f.Key==Install.AsyncComputeKey);
            Install.UpdateIni(ini,new Dictionary<Field,string>{{field,"on"}});
            Require(Refused(()=>install.RefuseVariable(p,Install.ThreadsKey,"8")) && !Refused(()=>install.RefuseVariable(p,Install.ThreadsKey,"5")) && !Refused(()=>install.RefuseVariable(p,"LARP_HDR","1")),"more recording threads can be set beside asynchronous compute");
            p.Advanced[Install.ThreadsKey]="8";
            Require(Of(Env(install,p),Install.ThreadsKey)=="5" && install.ThreadsLowered(p) && p.Advanced[Install.ThreadsKey]=="8","a pair saved elsewhere starts with more than 5 recording threads, or the profile was changed");
            Require(Of(Env(install,p),Install.AsyncComputeSwitch)=="1","asynchronous compute switched on is not told to the runtime");
            Install.UpdateIni(ini,new Dictionary<Field,string>{{field,"default"}});
            Require(Of(Env(install,p),Install.ThreadsKey)=="8" && !install.ThreadsLowered(p),"the recording threads are lowered without asynchronous compute");
            Require(String.IsNullOrEmpty(Of(Env(install,p),Install.AsyncComputeSwitch)),"asynchronous compute is told to the runtime though it is off");
        }
        static void Cleaning(string root) {
            var install=new Install(Path.Combine(root,"older")); Directory.CreateDirectory(install.Root);
            string before="{\"Game\":\"G\",\"MaxFps\":\"60\",\"Refresh\":\"165\",\"TexturePressure\":false,\"DlssPreset\":\"K\",\"DefaultsAdded\":155,\"Advanced\":{\"LARP_KEEP_USED\":\"1\",\"LARP_QUAD_NO_WAIT\":\"1\",\"LARP_HOST_FRAME_RATE\":\"60\",\"LARP_XMA_PRIORITY\":\"2\",\"LARP_DSTORAGE_ORDER\":\"oldest\",\"LARP_HDR\":\"1\",\"LARP_FRAME_CAP\":\"90\"}}";
            File.WriteAllText(install.Saved,before); File.WriteAllText(install.Saved+".bak",before.Replace("\"G\"","\"B\""));
            var p=install.Read();
            Require(p.MaxFps=="Off" && !Profile.Unread.Any(p.Advanced.ContainsKey) && !p.Advanced.ContainsKey("LARP_XMA_PRIORITY"),"an old profile is not cleaned");
            Require(p.Game=="G" && p.TextureBrake=="Off" && p.DlssPreset=="K" && p.Refresh=="165" && p.Advanced.Count==3 && p.Advanced["LARP_DSTORAGE_ORDER"]=="oldest" && p.Advanced["LARP_HDR"]=="1" && p.Advanced["LARP_FRAME_CAP"]=="90","cleaning changed another setting");
            Require(File.ReadAllText(install.BeforeCleaning)==before && File.ReadAllText(install.Saved+".bak").Contains("\"B\"") && !File.ReadAllText(install.Saved).Contains("LARP_KEEP_USED"),"the profile was cleaned without a copy, over the previous one, or not in the file");
            var previous=install.ReadBackup();
            Require(previous.Game=="B" && previous.MaxFps=="Off" && !previous.Advanced.ContainsKey("LARP_XMA_PRIORITY"),"the previous profile comes back with what was cleaned");
            // Set again on purpose it stays, and the first copy is not written over.
            p.Advanced["LARP_XMA_PRIORITY"]="2"; install.Save(p);
            Require(install.Read().Advanced["LARP_XMA_PRIORITY"]=="2" && File.ReadAllText(install.BeforeCleaning)==before,"a profile is cleaned twice");
            // Another value is somebody's own; a profile without a preset was sent M.
            File.WriteAllText(install.Saved,"{\"Game\":\"G\",\"DefaultsAdded\":155,\"Advanced\":{\"LARP_XMA_PRIORITY\":\"1\"}}");
            p=install.Read();
            Require(p.Advanced["LARP_XMA_PRIORITY"]=="1" && p.DlssPreset=="M","somebody's own sound priority or the old DLSS preset is lost");
            // Nothing to clean: the file is left alone. A file that cannot be written does not stop the start.
            string plain="{\"Game\":\"G\",\"MaxFps\":\"Off\",\"DefaultsAdded\":155,\"Advanced\":{}}";
            File.Delete(install.BeforeCleaning); File.WriteAllText(install.Saved,plain); install.Read();
            Require(File.ReadAllText(install.Saved)==plain && !File.Exists(install.BeforeCleaning),"a profile without anything to clean is written");
            File.WriteAllText(install.Saved,before);
            using(new FileStream(install.Saved,FileMode.Open,FileAccess.Read,FileShare.Read)) Require(install.Read().MaxFps=="Off" && File.ReadAllText(install.Saved)==before,"a profile that is held open stops the start");
            Require(!Directory.EnumerateFiles(install.Root,"*.tmp").Any(),"a temporary file is left");
            Require(new Install(Path.Combine(root,"nobody")).Read().DefaultsAdded==Profile.CleanedSet,"a new profile would be cleaned");
        }

        // ---- the rows on the page --------------------------------------------------------------

        static IEnumerable<JsonElement> Nodes(JsonElement e) {
            if(e.ValueKind==JsonValueKind.Object) { if(e.TryGetProperty("type",out _)) yield return e; foreach(var p in e.EnumerateObject()) foreach(var n in Nodes(p.Value)) yield return n; }
            else if(e.ValueKind==JsonValueKind.Array) foreach(var c in e.EnumerateArray()) foreach(var n in Nodes(c)) yield return n;
        }
        static void Rows(Install install,Func<Profile> ready) {
            var profile=ready(); profile.Upscaler="dlss"; profile.FrameGen="4x";
            using(var launcher=new Launcher(install,profile,"Test",true)) {
                Func<object,JsonElement> ask=request=>JsonSerializer.SerializeToElement(launcher.WebDispatch(JsonSerializer.SerializeToElement(request)));
                var state=ask(new {kind="navigate",page="Settings"});
                Func<string,JsonElement> named=name=>Nodes(state).Single(n=>n.TryGetProperty("name",out var x) && x.ValueKind==JsonValueKind.String && x.GetString()==name);
                Func<string,string> hint=name=>Nodes(state).Single(n=>n.GetProperty("type").GetString()=="label" && n.GetProperty("text").GetString()==name).GetProperty("hint").GetString();
                Action<string,string> choose=(name,option)=>{ var box=named(name); int index=box.GetProperty("options").EnumerateArray().Select(o=>o.GetString()).ToList().IndexOf(option); Require(index>=0,name+" has no "+option); state=ask(new {kind="set",id=box.GetProperty("id").GetInt32(),value=index}); };
                Require(!Nodes(state).Any(n=>n.TryGetProperty("text",out var x) && x.ValueKind==JsonValueKind.String && x.GetString().StartsWith("Host pacing")),"the row without an effect is still there");
                choose("Frame-rate limit (fps)","60");
                Require(install.Read().Advanced[Install.LimitKey]=="60" && install.Read().MaxFps=="Off" && hint("Frame-rate limit (fps)").Contains("from 4x to 2x"),"the limit is not saved, or its effect on frame generation is not said");
                choose("Frame-rate limit (fps)","Just under the screen's refresh rate");
                Require(install.Read().Advanced[Install.LimitKey]=="auto" && hint("Frame-rate limit (fps)").Contains("held to 34"),"the limit under the screen's rate is not saved or not said");
                choose("Frame-rate limit (fps)","Off");
                Require(!install.Read().Advanced.ContainsKey(Install.LimitKey),"a limit switched off stays");
                Require(!hint("DLSS model preset").StartsWith("Not used"),"the preset row says it is not used");
                state=ask(new {kind="set",id=named("DLSS Ray Reconstruction").GetProperty("id").GetInt32(),value=true});
                Require(hint("DLSS model preset").StartsWith("Not used"),"the preset row does not follow Ray Reconstruction");
                choose("Lower texture detail when VRAM is full","Automatic");
                Require(install.Read().TextureBrake=="Automatic","the automatic texture brake is not saved");
                // The two game settings beside DLSS are the same entries as on the Game tab.
                foreach(var row in new[]{("NVIDIA Reflex","reflex","boost"),("Sharpening","upscaler_sharpening","0.3")}) {
                    choose(row.Item1,row.Item3);
                    Require(Install.ReadIni(install.SettingsFile(profile))[row.Item2]==row.Item3,row.Item1+" does not write the game's setting");
                    choose(row.Item1,"Default");
                    Require(Install.ReadIni(install.SettingsFile(profile))[row.Item2]=="default",row.Item1+" cannot be set back");
                }
                // Refused on both lists, and said.
                ask(new {kind="catalog-set",mode="advanced",key=Install.ThreadsKey,value="8"});
                var refused=ask(new {kind="catalog-set",mode="game",key=Install.AsyncComputeKey,value="on"});
                string value;
                Require(refused.GetProperty("failed").GetBoolean() && refused.GetProperty("message").GetString().Contains("not safe") &&
                    !(Install.ReadIni(install.SettingsFile(profile)).TryGetValue(Install.AsyncComputeKey,out value) && value=="on"),"asynchronous compute was saved beside 8 recording threads");
                ask(new {kind="catalog-set",mode="advanced",key=Install.ThreadsKey,value=""});
                // Switched on in the game's own menu: the home page says what the start does about it.
                string ini=install.SettingsFile(profile); var compute=install.GameFields.Single(f=>f.Key==Install.AsyncComputeKey);
                profile.Advanced[Install.ThreadsKey]="8";
                Install.UpdateIni(ini,new Dictionary<Field,string>{{compute,"on"}});
                state=ask(new {kind="navigate",page="Play"});
                Require(state.GetProperty("ready").GetBoolean() && state.GetProperty("reason").GetString()=="5 recording threads: asynchronous compute is on","the home page does not say that fewer threads record: "+state.GetProperty("reason").GetString());
                Install.UpdateIni(ini,new Dictionary<Field,string>{{compute,"default"}}); profile.Advanced.Remove(Install.ThreadsKey);
                Require(ask(new {kind="navigate",page="Play"}).GetProperty("reason").GetString()=="Game files checked","the home page keeps saying it");
                // The wizard: a limit that is still set is named on the last page and off once applied.
                profile.Advanced[Install.LimitKey]="60"; install.Save(profile);
                state=ask(new {kind="navigate",page="Setup"});
                Func<string,bool> press=text=>{ var found=Nodes(state).Where(n=>n.GetProperty("type").GetString()=="button" && n.GetProperty("text").GetString().StartsWith(text,StringComparison.Ordinal)).ToList(); if(found.Count!=1) return false; state=ask(new {kind="click",id=found[0].GetProperty("id").GetInt32()}); return true; };
                int pages=0; while(pages<9 && press("Next: ")) pages++;
                Require(pages==4 && state.GetRawText().Contains("Frame-rate limit: Off (now: 60)"),"the wizard's last page does not name the limit it takes away ("+pages+" pages)");
                Require(install.Read().Advanced[Install.LimitKey]=="60" && press("Apply optimized settings"),"the wizard cannot be applied, or changed the limit before that");
                Require(!install.Read().Advanced.ContainsKey(Install.LimitKey) && !profile.Advanced.ContainsKey(Install.LimitKey) && Install.Plan(profile).FrameGen==profile.FrameGen,"the wizard leaves a limit that lowers its frame generation");
                Require(!state.GetRawText().Contains("Frame-rate limit: Off (now"),"the wizard still names a limit after it is gone");
            }
            // Rows without a known effect say so.
            foreach(string dead in new[]{"desired_fps","graphics_quality_preset","texture_quality","sharpen_intensity"})
                Require(install.GameFields.Single(f=>f.Key==dead).Label.Contains("no effect known"),dead+" does not say that nothing uses it");
        }

        // ---- every variable written has a reader -------------------------------------------------

        /// Every LARP_ name the launcher can write is looked for in the runtime's source, as text in
        /// quotes outside comments. Build.ps1 names the two source folders; without them the report
        /// says that this was not checked. The other way round, every variable the runtime's document
        /// describes has a row on Advanced, or is one the launcher sets itself.
        static string Readers(Install packaged,Install install,Func<Profile> ready) {
            var written=new HashSet<string>(StringComparer.Ordinal);
            Action<IEnumerable<string>> add=names=>{ foreach(string name in names) if(name.StartsWith("LARP_",StringComparison.Ordinal)) written.Add(name); };
            var all=ready(); all.SmallVramMargin=all.DiagnosticMode=true; all.ModsEnabled=false; all.Upscaler="dlss"; all.FrameGen="4x"; all.TitleCap="60"; all.Advanced[Install.LimitKey]="60";
            var outside=new HashSet<string>(Environment.GetEnvironmentVariables().Keys.Cast<string>(),StringComparer.OrdinalIgnoreCase);
            add(Env(install,all).Keys.Where(k=>!outside.Contains(k)));
            add(new Profile().Advanced.Keys); add(Profile.AddedDefaults.Select(d=>d.Key)); add(Quick.All.Select(q=>q.Key)); add(new[]{Launcher.NameKey,Install.ThreadsKey});
            foreach(var gpu in new[]{("NVIDIA GeForce RTX 5090",32768),("NVIDIA GeForce RTX 5070",12288),("NVIDIA GeForce RTX 4060",8188),("NVIDIA GeForce RTX 3080",10240),("NVIDIA GeForce RTX 2060",6144),("NVIDIA GeForce GTX 1080 Ti",11264),("AMD Radeon RX 9070 XT",16384),("AMD Radeon RX 7900 XTX",24576),("AMD Radeon RX 580",8192),("Intel(R) Arc(TM) B580 Graphics",12288),("",0)})
                foreach(bool upload in new[]{true,false}) {
                    var hw=HardwareAdvisor.Classify(gpu.Item1,gpu.Item2,upload,upload ? gpu.Item2 : 256,"AMD Ryzen 7 9800X3D",16,32,2560,1440,144,true);
                    foreach(var preset in HardwareAdvisor.Recommend(hw).Presets) add(Written(preset,hw).Advanced.Keys);
                }
            string source=Environment.GetEnvironmentVariable("LIVELEEK_RUNTIME_SOURCE"), own=Environment.GetEnvironmentVariable("LIVELEEK_LAUNCHER_SOURCE");
            if(String.IsNullOrWhiteSpace(source) || !Directory.Exists(source)) return "NOT RUN: whether the runtime reads every variable the launcher writes ("+written.Count+"). The runtime's source is not here.";
            var quoted=new Regex("\"(LARP_[A-Z0-9_]+)\"");
            Func<string,IEnumerable<string>> names=file=>File.ReadLines(file).Where(l=>!l.TrimStart().StartsWith("//",StringComparison.Ordinal)).SelectMany(l=>quoted.Matches(l).Cast<Match>()).Select(m=>m.Groups[1].Value);
            var read=new HashSet<string>(StringComparer.Ordinal);
            var folders=new Stack<string>(new[]{"crates","apps"}.Select(d=>Path.Combine(source,d)).Where(Directory.Exists));
            while(folders.Count>0) {
                string folder=folders.Pop();
                foreach(string file in Directory.EnumerateFiles(folder,"*.rs")) read.UnionWith(names(file));
                foreach(string next in Directory.EnumerateDirectories(folder)) if(!new[]{"target","test-target","tests",".git"}.Contains(Path.GetFileName(next))) folders.Push(next);
            }
            Require(read.Count>200,"the runtime's source has only "+read.Count+" variables");
            // Whatever the code names beside what was collected by running it (Setup, the benchmark).
            if(!String.IsNullOrWhiteSpace(own) && Directory.Exists(own))
                foreach(string file in Directory.EnumerateFiles(own,"*.cs").Where(f=>!f.EndsWith("Tests.cs",StringComparison.Ordinal))) add(names(file).Where(n=>!Profile.Unread.Contains(n)));
            var dead=written.Where(n=>!read.Contains(n)).OrderBy(n=>n,StringComparer.Ordinal).ToList();
            Require(dead.Count==0,"the runtime reads none of these, which the launcher writes: "+String.Join(", ",dead));
            Require(!Profile.Unread.Any(read.Contains),"a variable that is cleaned out has a reader after all");
            foreach(var field in packaged.EnvFields.Where(f=>!read.Contains(f.Key))) Require(field.Description.StartsWith("No effect",StringComparison.Ordinal),field.Key+" is listed on Advanced without a reader, and does not say so");
            foreach(var field in packaged.GameFields.Where(f=>f.Env.Length>0 && !read.Contains(f.Env))) Require(false,field.Key+" names "+field.Env+", which the runtime does not read");
            string document=Path.Combine(source,"docs","environment-variables.md");
            var described=new HashSet<string>(File.ReadLines(document).Select(l=>Regex.Match(l,@"^\|\s*`(LARP_[A-Z0-9_]+)`")).Where(m=>m.Success).Select(m=>m.Groups[1].Value),StringComparer.Ordinal);
            Require(described.Count>200,"the runtime's document describes only "+described.Count+" variables");
            var unlisted=described.Where(n=>!packaged.EnvFields.Any(f=>f.Key==n) && !packaged.Managed(n) && n!="LARP_BENCHMARK").OrderBy(n=>n,StringComparer.Ordinal).ToList();
            Require(unlisted.Count==0,"Resources\\environment.tsv has no row for "+String.Join(", ",unlisted)+", which "+document+" describes");
            return "PASS: the runtime's source reads all "+written.Count+" variables the launcher writes. Every row of Advanced has a reader or says that it has no effect, and all "+described.Count+" described variables have a row or are set by the launcher.";
        }
    }
}
