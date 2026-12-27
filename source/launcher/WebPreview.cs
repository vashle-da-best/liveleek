using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.Json;
using System.Threading;

namespace Liveleek {
    /// `Liveleek.exe --web-preview <folder>`: writes the launcher's page once for each view, as a
    /// file that stands alone. Each holds the real page and the answers the real launcher code
    /// gave in a scratch install (made-up game folder, made-up saves and mods), so a browser can
    /// draw it at any window size without a launcher window being shown. Nothing of the real
    /// install is read, and no game or runtime is started. The files are for looking at the
    /// layout: their buttons answer with the same recorded state.
    internal static class WebPreview {
        static IEnumerable<JsonElement> Nodes(JsonElement root) {
            if(root.ValueKind!=JsonValueKind.Object) yield break;
            if(root.TryGetProperty("type",out _)) yield return root;
            if(root.TryGetProperty("children",out var children))
                foreach(var c in children.EnumerateArray()) foreach(var n in Nodes(c)) yield return n;
            if(root.TryGetProperty("rows",out var rows))
                foreach(var row in rows.EnumerateArray()) foreach(var cell in row.EnumerateArray())
                    foreach(var n in Nodes(cell.GetProperty("node"))) yield return n;
        }
        // Answers every request with the recorded state; the two lists with their recorded rows.
        const string Stub="""
            (()=>{const P=__DATA__;let back=null;
             const answer=o=>setTimeout(()=>back&&back(JSON.stringify(o)),0);
             const bridge={receiveMessage:f=>{back=f},sendMessage:raw=>{const m=JSON.parse(raw);
              if(m.kind==='window'){if(m.action==='state')answer({kind:'window',native:true,maximized:false});return}
              if(m.kind==='catalog'){answer(P.catalogs[m.mode]);return}
              if(m.kind==='pad'){answer({kind:'pad',buttons:-1});return}
              if(m.kind==='pictures'){answer({kind:'pictures',pictures:{}});return}
              answer(P.state)}};
             try{Object.defineProperty(window,'external',{value:bridge,configurable:true})}catch{window.external=bridge}
             // A still picture: nothing is caught half way through a fade or a slide.
             const still=document.createElement('style');still.textContent='*,*:before,*:after{transition:none!important;animation:none!important}';document.head.append(still)})();
            """;
        static string Page(object state,object advanced,object game,string after,Func<string,string> show) {
            string data=show(JsonSerializer.Serialize(new { state, catalogs=new { advanced, game } }));
            string script=after==null ? null : "LL.afterRender=()=>{LL.afterRender=null;setTimeout(()=>{"+after+"},0)};";
            string page=WebHost.Markup(script);
            int body=page.IndexOf("<body>",StringComparison.Ordinal);
            if(body<0) throw new InvalidOperationException("The launcher page has no body.");
            return page.Insert(body+6,"<script>"+Stub.Replace("__DATA__",data)+"</script>");
        }

        /// The advice in the result's window, for made-up PCs, through the page's own requests.
        static void AdviceViews(Launcher host,Install install,Profile profile,UiState ui,BenchmarkRun trial,Func<object,JsonElement> dispatch,Action<string,JsonElement,string> write) {
            var codec=new JsonCodec(); string was=codec.Serialize(profile);
            Action<string> settings=quality=> {
                AdviceTests.Player(p=>{ foreach(string key in new[]{ "Console","RayTracing","Upscaler","Quality","FrameGen","Generator","DlssPreset","TexturePressure","StreamBudget","CardBudget" }) AdviceChange.Set(profile,key,AdviceChange.Get(p,key)); });
                profile.Resolution="3440x1440"; profile.Quality=quality; profile.RayReconstruction=true; profile.SmallVramMargin=true; install.Save(profile);
            };
            int number=0;
            int left=0;
            Func<string,int,bool,BenchmarkRun.Zone[],JsonElement> fly=(card,mib,finished,zones)=> {
                Install.Write(Path.Combine(trial.Results,"result.json"),AdviceTests.Written(profile,new Dictionary<string,string> { {"LARP_VRAM_MARGIN_MB",profile.SmallVramMargin ? "small" : ""} },"3440x1440",finished,false,zones));
                var result=trial.ReadResult(left,!finished && left==0); result.crashed=left!=0; result.id="run-"+(++number);
                host.ShowAdvice(new AdviceCase { Pc=null, Windows=_=>null, DlssGeneration=true, FsrGeneration=true },result);
                return dispatch(new { kind="navigate", page="Play" });
            };
            Func<string,object> act=action=>new { kind="benchmark", action, id="run-"+number, ticked=new[]{ "reserve-back","scale-down" } };
            var hardware=AdviceRun.Hardware;
            const string r5070="NVIDIA GeForce RTX 5070";
            try {
                AdviceRun.Hardware=()=>AdviceTests.Pc(r5070,12282);
                Directory.CreateDirectory(install.Full(profile.Dlss)); File.WriteAllText(Path.Combine(install.Full(profile.Dlss),"nvngx_dlss.dll"),"inert preview file");
                BenchmarkRun.Zone[] slow={ AdviceTests.Zone("Island road",27.3,0.01,0.09,11000), AdviceTests.Zone("Downtown",24.2,0.07,0.08,11000), AdviceTests.Zone("Fast drive",31.4,0.12,0.012,11000,1450,14) };
                settings("quality"); write("advice-suggestions",fly(r5070,12282,true,slow),null);
                write("advice-nothing-ticked",fly(r5070,12282,true,slow),"document.querySelectorAll('[data-advice]:checked').forEach(e=>e.click())");
                write("advice-keyboard",fly(r5070,12282,true,slow),"document.querySelector('[data-advice]').focus()");
                write("advice-applied",dispatch(act("advice-use")),null);
                BenchmarkRun.Zone[] better={ AdviceTests.Zone("Island road",34.8,0.01,0.14,11000), AdviceTests.Zone("Downtown",30.1,0.09,0.13,11000), AdviceTests.Zone("Fast drive",30.4,0.1,0.12,11000,92) };
                write("advice-compare",fly(r5070,12282,true,better),null);
                BenchmarkRun.Zone[] other={ AdviceTests.Zone("Island road",34.8,0.01,0.14,11000), AdviceTests.Zone("Downtown",30.1,0.09,0.13,11000), AdviceTests.Zone("Fast drive",26.2,0.3,0.12,11000,92) };
                settings("quality"); fly(r5070,12282,true,slow); dispatch(act("advice-use")); write("advice-mixed",fly(r5070,12282,true,other),null);
                // The launcher was closed since: Undo on Play, and beside a crash report.
                settings("quality"); fly(r5070,12282,true,slow); dispatch(act("advice-use")); host.ShowBenchmark(null,null);
                write("play-suggested",dispatch(new { kind="poll" }),null); write("play-suggested-undo",dispatch(new { kind="poll" }),"document.querySelector('#bench-undo').click()");
                var lost=new CrashCase { Code=unchecked((int)0x887A0005), Log=CrashScan.Text(CrashTests.Play+CrashTests.Lost("0x887A0006")) }; var verdict=CrashJudge.Judge(lost); var facts=CrashTests.Facts(); var clean=new CrashCleaner();
                host.CrashSample(new CrashShown { Id="suggested", Benchmark=true, What=verdict.What, Reason=verdict.Told, Known=verdict.Known, Advice=verdict.Advice.ToArray(), Full=CrashText.Full(lost,verdict,facts,clean), Short=CrashText.Short(lost,verdict,facts,clean,CrashLinks.FluxerLimit), File=facts.File, Folder=install.Root });
                write("crash-suggested",dispatch(new { kind="poll" }),null); write("crash-suggested-undone",dispatch(act("advice-undo")),null); host.CrashSample(null);
                // A run that crashed with suggested settings in use: no advice, only the way back.
                settings("quality"); fly(r5070,12282,true,slow); dispatch(act("advice-use")); left=5; write("advice-crashed",fly(r5070,12282,false,new[]{ slow[1] }),null); left=0;
                settings("quality"); fly(r5070,12282,true,slow); write("advice-kept",dispatch(act("advice-keep")),null);
                profile.Quality="balanced"; write("advice-stale",dispatch(new { kind="poll" }),null);
                settings("quality"); ui.AdviceKept.Clear(); write("advice-stopped",fly(r5070,12282,false,new[]{ slow[1] }),null);
                write("advice-no-figures",fly(r5070,12282,false,new[]{ new BenchmarkRun.Zone { name="Downtown", fps=20, low1=15, median=50, frames=20 } }),null);
                settings("quality"); profile.SmallVramMargin=false; write("advice-processor",fly(r5070,12282,true,new[]{ AdviceTests.Zone("Downtown",29,0.24,0.2,11000), AdviceTests.Zone("Fast drive",24.2,0.31,0.12,11000,110) }),null);
                write("advice-parts",fly(r5070,12282,true,new[]{ AdviceTests.Zone("Downtown",25.3,0.03,0.2,11000), AdviceTests.Zone("Island road",26.1,0,0.2,11000), AdviceTests.Zone("Fast drive",20.4,0.31,0.12,11000,110) }),null);
                write("advice-good",fly(r5070,12282,true,new[]{ AdviceTests.Zone("Downtown",44,0.12,0.2,11000), AdviceTests.Zone("Fast drive",40.2,0.2,0.12,11000) }),null);
                AdviceRun.Hardware=()=>AdviceTests.Pc("NVIDIA GeForce RTX 5090",32607);
                settings("performance"); profile.SmallVramMargin=false; write("advice-headroom",fly("",0,true,new[]{ AdviceTests.Zone("Downtown",71,0.35,0.5,30000), AdviceTests.Zone("Fast drive",66,0.41,0.45,30000) }),null);
                AdviceRun.Hardware=()=>AdviceTests.Pc("AMD Radeon RX 9070 XT",16304);
                settings("quality"); profile.Upscaler="fsr"; profile.DlssPreset=""; profile.RayReconstruction=false; profile.SmallVramMargin=false; profile.FrameGen="off"; profile.TextureBrake="Automatic"; install.Save(profile);
                write("advice-amd",fly("AMD Radeon RX 9070 XT",16304,true,new[]{ AdviceTests.Zone("Downtown",25.1,0.02,0.2,15000), AdviceTests.Zone("Island road",26.3,0.02,0.2,15000), AdviceTests.Zone("Fast drive",23.4,0.3,0.01,15000,1450,14) }),null);
            } finally {
                for(int i=0;i<30 && File.Exists(install.AdviceInUse);i++) dispatch(act("advice-undo"));
                AdviceRun.Hardware=hardware;
                var old=codec.Deserialize<Profile>(was);
                foreach(var one in typeof(Profile).GetProperties()) if(one.CanWrite && one.Name!="DataBeforeUse") one.SetValue(profile,one.GetValue(old));
                install.Save(profile); File.Delete(Path.Combine(install.Full(profile.Dlss),"nvngx_dlss.dll")); File.Delete(Path.Combine(trial.Results,"result.json"));
            }
        }

        internal static void Write(string folder) {
            Directory.CreateDirectory(folder);
            string root=Path.Combine(Path.GetTempPath(),"liveleek-preview-"+Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(root);
            try {
                // An install that can start: inert stand-ins for the runtime, a shader and the game.
                string home=Path.Combine(root,"Liveleek"), pc=Path.Combine(root,"pc");
                var install=new Install(home);
                Directory.CreateDirectory(install.Shaders);
                File.WriteAllText(install.Runtime,"inert preview file "+Launcher.NameKey);
                File.WriteAllText(Path.Combine(install.Shaders,"preview.dxil"),"inert preview shader");
                var profile=new Profile { Game=Path.Combine(pc,"drive","Games","The Game") };
                Directory.CreateDirectory(Path.GetDirectoryName(install.GameExe(profile)));
                File.WriteAllText(install.GameExe(profile),"inert preview title");
                File.WriteAllText(Path.Combine(Path.GetDirectoryName(install.GameExe(profile)),"MicrosoftGame.config"),"<Game><TitleId>"+SaveSearch.Title+"</TitleId></Game>");
                Install.Write(Path.Combine(home,"mods","catalog","mods.json"),"{\"mods\":["+String.Join(",",new[]{
                    "Sample trainer|a/trainer|tools","Sample radio pack|a/radio|audio","Sample handling tweak|a/handling|vehicles",
                    "Sample weather set|a/weather|visual","Sample camera|a/camera|visual","Sample map blips|a/blips|fun" }
                    .Select((m,i)=>{ var p=m.Split('|'); return "{\"id\":\"sample-"+i+"\",\"name\":\""+p[0]+"\",\"repo\":\""+p[1]+"\",\"category\":\""+p[2]+"\",\"by\":\"someone\",\"about\":\"A made-up mod for the preview pictures.\"}"; })
                    // Three whose pages name others: a need, a clash and a version too old for it.
                    .Append("{\"id\":\"sample-dance\",\"name\":\"Sample dances\",\"repo\":\"a/dance\",\"category\":\"fun\",\"by\":\"someone\",\"about\":\"A made-up mod whose page names others.\",\"body\":\"Dance anywhere.\\n\\nRequires Sample trainer 2.0 or newer. It needs Sample menu kit.\\n\\nDo not use it together with Sample camera.\"}")
                    .Append("{\"id\":\"sample-kit\",\"name\":\"Sample menu kit\",\"repo\":\"a/kit\",\"category\":\"tools\",\"by\":\"someone\",\"about\":\"A made-up kit other mods build on.\"}"))+"]}");
                // Made-up saves: Liveleek's own, three builds at their default folders, two beside installs.
                var day=DateTime.UtcNow.Date.AddHours(-3);
                string local=Path.Combine(pc,"AppData","Local"), roaming=Path.Combine(pc,"AppData","Roaming"), low=Path.Combine(pc,"AppData","LocalLow"), drive=Path.Combine(pc,"drive");
                SaveSamples.Build(install.Data(profile),SaveSearch.Title,day.AddDays(-21),("First Light",3.0),("First Light",3.0));
                SaveSamples.Write(Path.Combine(install.Data(profile),SaveSearch.Title),"SettingsProfileSettings",1,Encoding.ASCII.GetBytes("inert"));
                SaveSamples.Build(Path.Combine(local,"victory","data"),SaveSearch.Title,day,("Harbour Run",52.47),("Harbour Run",52.47),("Night Shift",42.57),("Open Road",37.62),("Open Road",37.62),("Long Way Round",30.69),("Paper Trail",19.8));
                SaveSamples.Build(Path.Combine(roaming,"app.skuza.vodka","data"),SaveSearch.Title,day.AddDays(-6),("Open Road",37.62),("Long Way Round",30.69));
                SaveSamples.Build(Path.Combine(local,"larp","data"),SaveSearch.Title,day.AddDays(-33),("Paper Trail",19.8));
                string darner=Path.Combine(drive,"Games","Darner");
                SaveSamples.Build(Path.Combine(darner,"data"),SaveSearch.Title,day.AddDays(-12),("Night Shift",41.0),("Night Shift",40.2));
                SaveSamples.Build(Path.Combine(darner,"data",SaveSearch.Title,"profiles"),"2",day.AddDays(-15),("First Light",2.0));
                File.WriteAllText(Path.Combine(darner,"darner.exe"),"inert preview file");
                // One save whose header contradicts itself: shown as unknown, never guessed.
                var torn=SaveSamples.Header("Night Shift",40.2,2,day.AddDays(-14));
                BitConverter.GetBytes(77f).CopyTo(torn,0x158);
                SaveSamples.Write(Path.Combine(darner,"data",SaveSearch.Title),"SARC0001",3,torn);
                var saves=SaveSearch.Find(install.Data(profile),"",SaveSearch.Title,true,TimeSpan.FromSeconds(20),CancellationToken.None,null,new[]{drive},new[]{local,roaming,low});

                // The scratch folders are shown as the places they stand for.
                Func<string,string> show=json=> {
                    Func<string,string> esc=path=>JsonSerializer.Serialize(path).Trim('"');
                    return json.Replace(esc(Path.Combine(pc,"AppData")),esc(@"C:\Users\You\AppData")).Replace(esc(drive),esc(@"D:")).Replace(esc(home),esc(@"D:\Games\Liveleek"))
                        .Replace(esc(root),esc(@"D:\Games"));
                };
                var written=new List<string>();
                var ui=new UiState { Tour=UiState.TourNow, NewsSeen=BuildIdentity.Version };
                using(var host=new Launcher(install,profile,null,true)) {
                    host.StartWeb(ui,false,json=>{ });
                    host.SavesRoots=new[]{drive}; host.SavesAppData=new[]{local,roaming,low};
                    Func<object,JsonElement> dispatch=request=>JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(request)));
                    Func<string,JsonElement> go=page=>dispatch(new { kind="navigate", page });
                    Func<string,JsonElement> tab=name=> {
                        var now=dispatch(new { kind="poll" });
                        var button=Nodes(now.GetProperty("tree")).First(n=>n.GetProperty("type").GetString()=="button" && n.GetProperty("text").GetString()==name);
                        return dispatch(new { kind="click", id=button.GetProperty("id").GetInt32() });
                    };
                    dispatch(new { kind="ready" });
                    object advanced=host.WebDispatch(JsonSerializer.SerializeToElement(new { kind="catalog", mode="advanced" }));
                    object game=host.WebDispatch(JsonSerializer.SerializeToElement(new { kind="catalog", mode="game" }));
                    Action<string,JsonElement,string> write=(name,state,after)=> {
                        File.WriteAllText(Path.Combine(folder,name+".html"),Page(state,advanced,game,after,show),new UTF8Encoding(false));
                        written.Add(name);
                    };
                    write("play",go("Play"),null);
                    // The benchmark: its button, a run, and both endings, from files written here.
                    BenchmarkTests.Files(install); write("play-benchmark-get",go("Play"),null);
                    write("play-benchmark-own",go("Play"),"document.querySelector('#bench-own').click()");
                    BenchmarkSaveTests.Shown(install,dispatch,write);
                    // The same page before the game was ever started, with saves that were kept, and with a file that is held.
                    foreach(var (name,was,with) in new[]{ ("play-benchmark-first","\"settings\":true","\"settings\":false"),("play-benchmark-kept","\"kept\":null","\"kept\":\"D:\\\\Games\\\\Liveleek\\\\benchmark\\\\rbench-save-kept-20261223-201500\""),("play-benchmark-held","\"state\":\"ready\"","\"state\":\"held\",\"problem\":\""+BenchmarkSave.Held+"\",\"was\":\"\"") }) {
                        string now=go("Play").GetRawText(); if(!now.Contains(was)) throw new Exception("The preview has no "+was+"."); if(name.EndsWith("held")) now=now.Replace("\"problem\":null","\"unused\":null"); write(name,JsonDocument.Parse(now.Replace(was,with)).RootElement,null);
                    }
                    write("play-benchmark",go("Play"),null); write("play-benchmark-remove",go("Play"),"document.querySelector('#bench-remove').click()");
                    var trial=new BenchmarkRun { Folder=Path.Combine(root,"run") };
                    Action<object> stage=o=>Install.Write(Path.Combine(trial.Results,"status.json"),JsonSerializer.Serialize(o));
                    stage(new { stage="flying", text="Ocean Beach, part 3 of 6", done=0.42 }); host.ShowBenchmark(trial,null); write("play-benchmark-running",go("Play"),null);
                    Install.Write(Path.Combine(trial.Results,"result.json"),"{\"format\":\"liveleek-benchmark-1\",\"finished\":true,\"version\":\"1.3.58.ribbit\",\"game\":{\"fps\":24.6,\"low1\":17.2,\"median_ms\":40.4,\"p99_ms\":58.9,\"frames\":4210,\"within_33ms_percent\":18.4,\"frames_over_50ms\":212,\"frames_over_100ms\":0},\"shown\":{\"generator\":\"DLSS 4x\",\"fps\":96.4},"+
                        "\"zones\":[{\"name\":\"Ocean Beach\",\"fps\":26.1,\"low1\":19.0},{\"name\":\"Downtown\",\"fps\":22.8,\"low1\":15.9},{\"name\":\"Swamp\"}],\"settings\":{\"output\":\"3440x1440\",\"upscaler\":\"dlss\",\"frame_generation\":\"4x\"},\"warnings\":[\"Shaders were still being made during the warm-up lap.\"]}");
                    var flown=trial.ReadResult(0,false); flown.save="Night Shift, 17 December 2026, 18:23"; host.ShowBenchmark(null,flown); write("play-benchmark-result",go("Play"),null);
                    Install.Write(Path.Combine(trial.Results,"result.json"),"{\"format\":\"liveleek-benchmark-1\",\"provisional\":true,\"finished\":false,\"reason\":\"The game ended in Downtown, before the benchmark was finished.\",\"zones\":[{\"name\":\"Ocean Beach\",\"fps\":26.1,\"low1\":19.0},{\"name\":\"Downtown\"}]}");
                    host.ShowBenchmark(null,trial.ReadResult(unchecked((int)0xC0000005),false)); write("play-benchmark-failed",go("Play"),null);
                    AdviceViews(host,install,profile,ui,trial,dispatch,(name,state,after)=>write(name,state,after));
                    host.ShowBenchmark(null,null); Directory.Delete(Path.Combine(home,"assets","benchmark"),true);
                    // The crash report: both texts, a clipboard that is held, a text that is too long.
                    var lost=new CrashCase { Code=unchecked((int)0x887A0005), ModsOn=true, Log=CrashScan.Text(CrashTests.Play+CrashTests.Lost("0x887A0006")) };
                    var verdict=CrashJudge.Judge(lost); var facts=CrashTests.Facts(); var clean=new CrashCleaner();
                    var sample=new CrashShown { Id="1", What=verdict.What, Reason=verdict.Reason, Known=verdict.Known, Advice=verdict.Advice.ToArray(), Full=CrashText.Full(lost,verdict,facts,clean), Short=CrashText.Short(lost,verdict,facts,clean,CrashLinks.FluxerLimit), File=facts.File, Folder=root };
                    host.CrashSample(sample); write("crash",go("Play"),null); write("crash-short",go("Play"),"document.querySelector('#crash-brief').click()");
                    write("crash-carried",go("Play"),"LL.crash.full=LL.crash.full.replace('(please fill in)','On the bridge, driving north.');document.querySelector('#crash-brief').click()");
                    write("crash-long",go("Play"),"LL.crash.brief+='x'.repeat(900);document.querySelector('#crash-brief').click()");
                    sample.Note="Another program is using the clipboard. Press the button again, or select the text and press Ctrl+C."; sample.NoteBad=true; write("crash-held",go("Play"),null);
                    // The longest words: refused memory and the driver; DLSS and a launcher that was gone; no ray tracing.
                    void crashed(string name,CrashCase run) {
                        var said=CrashJudge.Judge(run); host.CrashSample(new CrashShown { Id=name, What=said.What, Reason=said.Told, Known=said.Known, Advice=said.Advice.ToArray(), Full=CrashText.Full(run,said,facts,clean), Short=CrashText.Short(run,said,facts,clean,CrashLinks.FluxerLimit), File=facts.File, Folder=root });
                        write("crash-"+name,go("Play"),null);
                    }
                    crashed("memory-driver",new CrashCase { Code=unchecked((int)0xC0000409), ModsOn=true, Event=new CrashEvent { Module="nvwgf2umx.dll", Code=0xC0000409 }, Log=CrashScan.Text(CrashTests.Play+"larp: The paging file is too small (os error 1455)\n") });
                    crashed("dlss",new CrashCase { Detached=true, Event=new CrashEvent { Module="nvngx_dlssg.dll", Code=0xC0000005 }, Log=CrashScan.Text(CrashTests.Play) });
                    crashed("no-rt",new CrashCase { Code=78, Log=CrashScan.Text(CrashTests.Begin+"host device: unsupported GPU: it reports no DirectX ray tracing (DXR tier 0), and larp needs DXR\n") });
                    host.CrashSample(null);
                    write("mods",go("Mods"),null);
                    // Two made-up mods in a profile, one with settings files and one that shows a name.
                    var store=host.Mods.Store; var made=store.Create("My mods");
                    Action<string,string,(string Place,string Text)[]> add=(id,name,files)=> {
                        string version=Path.Combine(store.LibraryRoot,id,"v1.2");
                        foreach(var f in files) Install.Write(Path.Combine(version,"files",f.Place.Replace('/','\\')),f.Text);
                        Install.Write(Path.Combine(version,"mod.json"),new JsonCodec().Serialize(new LibraryMod { Id=id, Name=name, Version="v1.2", Repo="someone/"+id, Files=files.Select(f=>f.Place).ToList(), Needs=new List<string>(), Assets=new List<ModAsset> { new ModAsset { Name=id+".zip", Sha256=new string((char)(97+id.Length%6),64) } }, LeftOut=new List<string>() }));
                        store.Change(made.Id,x=>x.Mods.Add(new ProfileMod { Id=id, Name=name, Version="v1.2", Enabled=true }));
                    };
                    add("sample-0","Sample trainer",new[]{ ("mods/Trainer.asi","inert"),
                        ("mods/Trainer.ini","; Sample trainer\r\n; Restart the game after a change.\r\n\r\n[keys]\r\nopen = F5\r\nback = Backspace\r\n\r\n[menu]\r\nscale = 1.0\r\nposition = left\r\nsounds = 1\r\n"), ("mods/Trainer/layout.toml","width = 420\n") });
                    add("verity-online","Sample co-op mod",new[]{ ("mods/duomp.dll","inert") });
                    profile.ModProfile=made.Id; profile.Advanced[Launcher.NameKey]="Leonida Lou"; install.Save(profile);
                    store.Sync(store.Profile(made.Id));
                    Install.Write(Path.Combine(store.Live(made.Id),"mods","duomp","online.ini"),"name=Player\nlook=0\nquick_keys=1\npvp=0\n");
                    write("mods-installed",go("Mods"),null);
                    foreach(var mod in new[]{("mods-config","sample-0","mods/Trainer.ini"),("mods-config-name","verity-online",null)}) {
                        dispatch(new { kind="mods", action="open", id=mod.Item2 });
                        for(int i=0;i<200 && dispatch(new { kind="poll" }).GetProperty("mods").GetProperty("detail").GetProperty("loading").GetBoolean();i++) Thread.Sleep(25);
                        write(mod.Item1,dispatch(new { kind="mods", action="config", id=mod.Item2, place=mod.Item3 }),"document.querySelector('#s-config').click()");
                    }
                    // What a page asks for, before and after installing; the warnings in My mods; a code to look into and one to send.
                    Action<string,string> page=(name,id)=> {
                        dispatch(new { kind="mods", action="open", id });
                        for(int i=0;i<200 && dispatch(new { kind="poll" }).GetProperty("mods").GetProperty("detail").GetProperty("loading").GetBoolean();i++) Thread.Sleep(25);
                        write(name,dispatch(new { kind="poll" }),null);
                    };
                    page("mods-needs","sample-dance");
                    dispatch(new { kind="mods", action="close" });
                    add("sample-dance","Sample dances",new[]{ ("mods/Dances.asi","inert") }); add("sample-4","Sample camera",new[]{ ("mods/Camera.asi","inert") });
                    write("mods-warnings",go("Mods"),null); page("mods-needs-installed","sample-dance"); dispatch(new { kind="mods", action="close" });
                    string code=host.Mods.Share(); write("mods-share",go("Mods"),null);
                    dispatch(new { kind="mods", action="profile-new", name="Friends" }); host.Mods.ReadCode("Try these: "+code+" have fun"); write("mods-code",go("Mods"),null);
                    dispatch(new { kind="mods", action="close" });
                    profile.Advanced.Remove(Launcher.NameKey); profile.ModProfile=""; install.Save(profile);
                    go("Settings");
                    foreach(string name in new[]{"Launch","Display","Performance","Game","Controls","Advanced"}) write("settings-"+name.ToLowerInvariant(),tab(name),null);
                    write("setup",go("Setup"),null);
                    write("setup-manual",tab("Manual & Tools"),null);
                    write("files",go("Files"),null);
                    write("activity",go("Activity"),null);
                    write("updates",go("Updates"),null);
                    profile.PreReleases=true; write("updates-pre-release",go("Updates"),null); profile.PreReleases=false;
                    write("updates-older",go("Updates"),"document.querySelectorAll('.ver')[3].click()");
                    AutoUpdate.Found=NewsTests.Sample(); AutoUpdate.Looked=true; write("updates-available",go("Updates"),null);
                    AutoUpdate.Found=null; write("updates-latest",go("Updates"),null); AutoUpdate.Forget();
                    write("whats-new",go("Play"),"const s=LL.state();s.news.seen='1.3.54.bunny';LL.news.open(s)");
                    // The saves window, its two questions, and the tour.
                    go("Files");
                    host.ShowSaves(saves,true);
                    var open=dispatch(new { kind="poll" });
                    write("saves",open,null);
                    write("saves-copy",open,"document.querySelector('#sv-copy').click()");
                    write("saves-use",open,"document.querySelector('#sv-use').click()");
                    // After a copy (its backup is listed), with a build's folder in use, with that folder
                    // gone, and after a copy that was cut short. All in the scratch folder.
                    var programs=SaveSearch.ProcessNames; SaveSearch.ProcessNames=()=>new HashSet<string>();
                    Func<JsonElement,Func<JsonElement,bool>,string> id=(state,which)=>state.GetProperty("saves").GetProperty("sets").EnumerateArray().First(which).GetProperty("id").GetString();
                    string other=id(open,s=>s.GetProperty("inPlace").GetBoolean());
                    var copied=dispatch(new { kind="saves", action="copy", id=other });
                    write("saves-copied",copied,"document.querySelector('#set-"+id(copied,s=>s.GetProperty("backup").GetBoolean())+"').click()");
                    write("saves-back",copied,"document.querySelector('#set-"+id(copied,s=>s.GetProperty("backup").GetBoolean())+"').click();document.querySelector('#sv-copy').click()");
                    var used=dispatch(new { kind="saves", action="use", id=other });
                    write("saves-in-place",used,null);
                    write("saves-own",used,"document.querySelector('#sv-own').click()");
                    string there=install.Data(profile); Directory.Move(there,there+"-away");
                    write("saves-lost",dispatch(new { kind="saves", action="open" }),null);
                    Directory.Move(there+"-away",there); dispatch(new { kind="saves", action="own" });
                    string title=Path.Combine(install.Data(profile),SaveSearch.Title), aside=Path.Combine(title,"saves-backup-20991231-235959");
                    string work=Path.Combine(title,"import-20991231-235959-preview.tmp");
                    Directory.Move(Path.Combine(title,"saves"),aside); Directory.CreateDirectory(Path.Combine(work,"saves"));
                    File.WriteAllText(Path.Combine(work,"moving"),"20991231-235959\nsaves\nsaves\n");
                    host.ShowSaves(saves,true); write("saves-cut-short",dispatch(new { kind="poll" }),null);
                    write("saves-mend",dispatch(new { kind="poll" }),"document.querySelector('#sv-mend').click()");
                    Directory.Delete(work,true); Directory.Move(aside,Path.Combine(title,"saves")); SaveSearch.ProcessNames=programs;
                    host.ShowSaves(saves,false);
                    write("tour-saves",dispatch(new { kind="poll" }),"LL.tour.start(false);LL.tour.go(3)");
                    write("tour-welcome",go("Play"),"LL.tour.start(true)");
                    go("Settings");
                    write("tour-settings",tab("Launch"),"LL.tour.start(false);LL.tour.go(5)");
                    var nameBox=Nodes(dispatch(new { kind="poll" }).GetProperty("tree")).First(n=>n.GetProperty("type").GetString()=="text" && n.TryGetProperty("name",out var called) && called.GetString()=="Player name");
                    write("settings-name-refused",dispatch(new { kind="set", id=nameBox.GetProperty("id").GetInt32(), value="4Lou" }),null);
                    // Last, a few variables set, so "changed" and the reset buttons are seen.
                    tab("Advanced");
                    dispatch(new { kind="catalog-set", mode="advanced", key="LARP_ANISO", value="8" });
                    dispatch(new { kind="catalog-set", mode="advanced", key="LARP_VRAM_RESERVE_MB", value="768" });
                    dispatch(new { kind="catalog-set", mode="advanced", key="LARP_HDR", value="1" });
                    write("settings-advanced-changed",dispatch(new { kind="poll" }),"const b=document.querySelector('[data-cat-filter=changed]');b.checked=true;b.dispatchEvent(new Event('change',{bubbles:true}))");
                    write("settings-advanced-search",dispatch(new { kind="poll" }),"const q=document.querySelector('[data-cat-filter=q]');q.value='vram';q.dispatchEvent(new Event('change',{bubbles:true}))");
                    write("settings-search-elsewhere",dispatch(new { kind="poll" }),"const q=document.querySelector('[data-cat-filter=q]');q.value='pre-release';q.dispatchEvent(new Event('change',{bubbles:true}))");
                    // The rows of 1.3.58's reflections and Ray Reconstruction, and the developers' sampler.
                    tab("Advanced");
                    foreach(var row in new[]{ ("reflections","refl_"),("ray-reconstruction","rr_"),("sample","_sample"),("order","_lpt") })
                        write("settings-advanced-"+row.Item1,dispatch(new { kind="poll" }),"const q=document.querySelector('[data-cat-filter=q]');q.value='"+row.Item2+"';q.dispatchEvent(new Event('change',{bubbles:true}))");
                    write("settings-display-set",tab("Display"),null);
                }
                // A fresh folder with nothing set up: what a first start shows under the tour.
                var bare=new Install(Path.Combine(root,"Fresh"));
                Directory.CreateDirectory(bare.Root);
                Install.Write(Path.Combine(bare.Root,"mods","catalog","mods.json"),"{\"mods\":[]}");
                using(var host=new Launcher(bare,new Profile(),null,true)) {
                    host.StartWeb(new UiState { Tour=UiState.TourNow, NewsSeen=BuildIdentity.Version },true,json=>{ });
                    var state=JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(new { kind="ready" })));
                    object advanced=host.WebDispatch(JsonSerializer.SerializeToElement(new { kind="catalog", mode="advanced" }));
                    object game=host.WebDispatch(JsonSerializer.SerializeToElement(new { kind="catalog", mode="game" }));
                    File.WriteAllText(Path.Combine(folder,"play-first-start.html"),Page(state,advanced,game,null,show),new UTF8Encoding(false));
                    written.Add("play-first-start");
                }
                File.WriteAllLines(Path.Combine(folder,"views.txt"),written);
            } finally { Directory.Delete(root,true); }
        }
    }
}
