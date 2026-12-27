using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Net;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Threading;

namespace Liveleek {
    // Inert test of the Mods page: made-up mods served from this PC through the real code, from
    // the list to a profile's folder. No outside server is asked and no game is started.
    internal static class ModTests {
        static void Require(bool condition,string message) { if(!condition) throw new Exception("Mods: "+message); }
        static void Refuses(string message,Action action) { try { action(); } catch(Exception e) when(ModCatalog.Ordinary(e)) { return; } throw new Exception("Mods: "+message); }
        static byte[] Zip(params (string Name,string Text)[] files) {
            using(var output=new MemoryStream()) {
                using(var zip=new ZipArchive(output,ZipArchiveMode.Create,true)) foreach(var f in files) using(var w=new StreamWriter(zip.CreateEntry(f.Name).Open(),new UTF8Encoding(false))) w.Write(f.Text);
                return output.ToArray();
            }
        }
        static byte[] Raw(string name,byte[] data) { using(var output=new MemoryStream()) { using(var zip=new ZipArchive(output,ZipArchiveMode.Create,true)) using(var w=zip.CreateEntry(name).Open()) w.Write(data,0,data.Length); return output.ToArray(); } }
        static string Sha(byte[] data) { return Convert.ToHexString(SHA256.HashData(data)).ToLowerInvariant(); }
        static string CacheName(string text) { return Sha(Install.Utf8.GetBytes(text)).Substring(0,24); }

        static void Layouts() {
            Func<string,string,string[],ModLayout> lay=(id,needs,files)=>{ var made=ModLayout.Arrange(id,files,_=>null); Require(made.Refused==null && String.Join(",",made.Needs)==needs,id+" needs \""+String.Join(",",made.Needs)+"\" "+made.Refused); return made; };
            Func<ModLayout,string> places=x=>String.Join("|",x.Files.Values.OrderBy(v=>v,StringComparer.Ordinal));
            // Shapes of real releases.
            var kerosene=lay("a","",new[]{"install.bat","bin/xinput1_4.dll","sdl3/SDL3.dll","mods/Kerosene.asi","mods/ViceHook.dll","mods/Kerosene/themes/x.ini","mods/Kerosene/update.bat","licenses/a.txt"});
            Require(places(kerosene)=="mods/Kerosene.asi|mods/Kerosene/themes/x.ini|mods/ViceHook.dll","a menu with its own loader: "+places(kerosene));
            Require(places(lay("b","vise",new[]{"Pack-1.0/README.md","Pack-1.0/scripts/a.luau","Pack-1.0/scripts/lib/b.luau","Pack-1.0/plugins/c.asi"}))=="plugins/c.asi|scripts/a.luau|scripts/lib/b.luau","a wrapped VISE mod");
            Require(places(lay("c","vise",new[]{"vise_core.dll","vise.ini","xinput1_4.dll","profiles/1.json","plugins/vise-luau.asi","plugins/radio.asi","plugins/radio/radio.ini"}))=="plugins/radio.asi|plugins/radio/radio.ini","a mod that ships all of VISE");
            Require(places(lay("d","",new[]{"Cars.asi","Cars.ini","README.txt","LICENSE"}))=="mods/Cars.asi|mods/Cars.ini","a loose .asi");
            Require(places(lay("e","vise",new[]{"script.luau"}))=="scripts/script.luau","a loose script");
            Require(places(lay("f","reshade",new[]{"hdr.addon64","hdr.ini"}))=="hdr.addon64|hdr.ini","a ReShade add-on");
            Require(places(lay("g","vise",new[]{"pack.id/mod.json","pack.id/scripts/x.luau","pack.id/scripts/kit/y.luau"}))=="packages/pack.id/mod.json|packages/pack.id/scripts/kit/y.luau|packages/pack.id/scripts/x.luau","a VISE package");
            Require(places(lay("h","",new[]{"radio/winmm.dll","radio/radio_style.ini"}))=="radio_style.ini|winmm.dll","a stand-in DLL");
            Require(places(lay("i","",new[]{"for-CNF/winmm.dll","for-Darner/mod.dll","source/src/lib.rs"}))=="winmm.dll","one build of several");
            Require(places(lay("j","",new[]{"a-vodka/winmm.dll","b-larp/winmm.dll","b-larp/x.ini"}))=="winmm.dll|x.ini","this launcher's build is not chosen first");
            Require(places(lay("k","",new[]{"hid.dll","settings.ini"}))=="hid.dll|settings.ini","a stand-in the runtime loads went elsewhere");
            Require(places(lay(ModLayout.Vise,"",new[]{"VISE/vise_core.dll","VISE/xinput1_4.dll","VISE/vise.ini","VISE/profiles/1.json","VISE/plugins/vise-luau.asi","VISE/README.md"}))=="plugins/vise-luau.asi|profiles/1.json|vise.ini|vise_core.dll|xinput1_4.dll","VISE itself");
            foreach(var refused in new[]{new[]{"Setup.exe","files/x.dll"},new[]{"install.ps1","install.cmd"},new[]{"App/App.exe","App/WebView2Loader.dll"},new[]{"notes.txt"}})
                Require(ModLayout.Arrange("z",refused,_=>null).Refused!=null,"taken: "+refused[0]);
            var pe=PeInfo.Read(Path.Combine(Environment.SystemDirectory,"kernel32.dll"));
            Require(pe.Valid && pe.X64 && pe.Exports.Contains("CreateFileW") && pe.Imports.Contains("ntdll.dll"),"a DLL's tables were not read.");
            // Built for ViceHook, for ScriptHook-VI and for neither.
            Func<string,string> built=import=>{ var made=new PeInfo { Valid=true }; made.Imports.Add(import); var l=ModLayout.Arrange("q",new[]{"Q.asi"},_=>made); return places(l)+l.WantsViceHook; };
            Require(built("ViceHook.dll")=="mods/Q.asiTrue" && built("ScriptHookVI.dll")=="plugins/Q.asiFalse" && built("user32.dll")=="mods/Q.asiFalse","an .asi went to the wrong loader.");
            Require(String.Join("+",ModAssets.Candidates(new[]{"Mod-1.0-linux.zip","Mod-1.0-source.zip","Mod-1.0-victory.zip","Mod-1.0-larp.zip","SHA256SUMS.txt"},"Mod",null)[0])=="Mod-1.0-larp.zip","the wrong download was chosen.");
            Require(String.Join("+",ModAssets.Candidates(new[]{"Pet.asi","Pet.ini","Pet.pdb"},"Pet",null)[0])=="Pet.asi+Pet.ini","loose files do not come together.");
            foreach(string bad in new[]{"../x","a/../b","/x","c:/x","a//b","con","a/nul.txt","x.","a\\b","a:b"}) Require(!ModPaths.Safe(bad),"path accepted: "+bad);
            Require(ModPaths.Safe("mods/My Mod/data.json"),"an ordinary path was refused.");
            Require(ModRecipes.Parse(Install.Resource("Liveleek.ModRecipes")).Mods.Count>0,"the recipes are empty.");
            Refuses("a recipe left the profile's folder.",()=>ModRecipes.Parse("{\"schema\":1,\"revision\":2,\"mods\":[{\"id\":\"x\",\"files\":{\"a\":\"../../bin/a.dll\"}}]}"));
        }
        static void Versions() {
            var mod=new CatalogMod { Latest="v0.14.1-alpha", Forge="github" };
            Require(ModManager.UpdateFor(mod,"v0.9.2-alpha")=="v0.14.1-alpha" && ModManager.UpdateFor(mod,"v0.14.1-alpha")==null && ModManager.UpdateFor(mod,"v0.15.0")==null && ModManager.UpdateFor(mod,"v0.14.1-beta")!=null,"the update check.");
            Require(ModManager.Compare("1.10","1.9")>0 && ModManager.Compare("v2","2.0.0")==0,"version order.");
        }

        /// The list with descriptions and pictures, and the plain one behind it.
        static void Lists(string root,int port,Dictionary<string,byte[]> served) {
            const string rich="{\"mods\":[{\"id\":\"a-mod\",\"name\":\"A mod\",\"repo\":\"a/b\",\"listedAt\":\"2026-12-25\",\"category\":\"fun\",\"verified\":true,\"summary\":\" Short \",\"body\":\"# All of it\",\"iconUrl\":\"https://x/i.png\",\"bannerUrl\":\"https://x/b.png\",\"gallery\":[\"https://x/1.png\",\"http://x/2.png\",\"https://x/4.svg?raw=true\",{\"url\":\"https://x/3.png\"},\"https://x/1.png\",7],\"gh\":{\"description\":\"Other\",\"image\":\"https://x/g.png\"}}]}";
            const string plain="{\"mods\":[{\"id\":\"a-mod\",\"name\":\"A mod\",\"repo\":\"a/b\",\"listedAt\":\"2026-12-25\",\"category\":\"fun\",\"gh\":{\"description\":\"Other\",\"image\":\"https://x/g.png\"}}]}";
            var mod=ModCatalog.Parse(rich)[0]; var bare=ModCatalog.Parse(plain)[0];
            Require(mod.Description=="Short" && mod.Body=="# All of it" && mod.Icon=="https://x/i.png" && mod.Image=="https://x/b.png" && mod.OwnerVerified && String.Join(" ",mod.Shots)=="https://x/1.png https://x/3.png","the full list was read wrongly.");
            Require(bare.Description=="Other" && bare.Body=="" && bare.Icon=="" && bare.Image=="https://x/g.png" && !bare.OwnerVerified && bare.Shots.Count==0,"the plain list was read wrongly.");
            using(var hidden=typeof(ModCatalog).Assembly.GetManifestResourceStream("Liveleek.Skyline")) using(var all=new MemoryStream()) {
                hidden.CopyTo(all); byte[] webp=all.ToArray(); Require(WebP.Is(webp) && !WebP.Is(Zip(("a","b"))),"WebP is not told from other files.");
                using(var picture=WebP.Read(webp,80_000_000)) { var seen=new HashSet<int>(); for(int i=0;i<64;i++) seen.Add(picture.GetPixel(picture.Width*(i%8)/8,picture.Height*(i/8)/8).ToArgb()); Require(picture.Width>100 && picture.Height>50 && seen.Count>8,"a WebP picture came out empty."); }
                try { WebP.Read(webp,100).Dispose(); throw new Exception("Mods: a WebP picture over the limit was read."); } catch(InvalidDataException) { }
                Array.Resize(ref webp,40); try { WebP.Read(webp,80_000_000).Dispose(); throw new Exception("Mods: half a WebP picture was read."); } catch(System.Runtime.InteropServices.ExternalException) { } catch(Exception e) when(ModCatalog.Ordinary(e)) { }
            }
            string at="http://127.0.0.1:"+port+"/"; var was=ModCatalog.Feeds; ModCatalog.Feeds=new[]{ at+"rich", at+"plain" };
            Action<string,string> serve=(name,text)=>{ lock(served) { if(text==null) served.Remove(name); else served[name]=Encoding.UTF8.GetBytes(text); } };
            try {
                string folder=Path.Combine(root,"lists"), kept=Path.Combine(folder,"mods.json"); var catalog=new ModCatalog(folder);
                Func<bool,string> read=again=>{ catalog.ReadList(again); return catalog.Find("a-mod")?.Description; };
                serve("rich",rich); serve("plain",plain); Require(read(true)=="Short" && catalog.Readme(catalog.Find("a-mod"))=="# All of it","the full list is not the one used.");
                foreach(string broken in new[]{ null, "<html>", "{\"mods\":[]}", "{\"mods\":7}" }) { serve("rich",broken); Require(read(true)=="Other","the plain list did not step in for: "+broken); }
                // Neither answers: the kept list stays as it was, and only a player who asked is told.
                serve("plain","<html>"); string before=File.ReadAllText(kept); File.SetLastWriteTimeUtc(kept,DateTime.UtcNow.AddDays(-1));
                Require(read(false)=="Other" && File.ReadAllText(kept)==before,"the kept list was lost."); Refuses("no list, and nothing said.",()=>read(true)); Require(File.ReadAllText(kept)==before,"a broken list was kept.");
            } finally { ModCatalog.Feeds=was; serve("rich",null); serve("plain",null); }
        }

        internal static void Run(string root) {
            Layouts(); Versions();
            var served=new Dictionary<string,byte[]>();
            using(var web=new HttpListener()) {
                int port; { var probe=new System.Net.Sockets.TcpListener(IPAddress.Loopback,0); probe.Start(); port=((IPEndPoint)probe.LocalEndpoint).Port; probe.Stop(); }
                web.Prefixes.Add("http://127.0.0.1:"+port+"/"); web.Start();
                new Thread(()=>{ try { while(true) { var c=web.GetContext(); byte[] data; lock(served) served.TryGetValue(Uri.UnescapeDataString(c.Request.Url.AbsolutePath.Substring(1)),out data);
                    if(data==null) c.Response.StatusCode=404; else { c.Response.ContentLength64=data.Length; c.Response.OutputStream.Write(data,0,data.Length); } c.Response.Close(); } } catch(Exception e) when(e is HttpListenerException || e is ObjectDisposedException || e is InvalidOperationException) { } }) { IsBackground=true }.Start();
                ModCatalog.Reroute=url=>new Uri("http://127.0.0.1:"+port+"/"+Uri.EscapeDataString(url.Split('/').Last()));
                try { Lists(root,port,served); Whole(Path.Combine(root,"mods-test"),served); Installing(Path.Combine(root,"install-test"),served); Archives(Path.Combine(root,"archive-test")); CoexistAndClassifierTests(Path.Combine(root,"coexist-test")); Loading(Path.Combine(root,"loading-test")); Programs(Path.Combine(root,"programs-test")); Manager(Path.Combine(root,"manager-test")); Buttons(Path.Combine(root,"buttons-test"),served); Needing(Path.Combine(root,"needs-test"),served); } finally { ModCatalog.Reroute=null; web.Stop(); }
            }
        }

        /// What lands in the game's folder, by a release's files and the player's choice (1.3.63).
        static void Installing(string root,Dictionary<string,byte[]> served) {
            var install=new Install(root); var profile=new Profile(); string catalog=Path.Combine(root,"mods","catalog");
            var entries=new List<string>();
            // A mod of the list with one release; a file served without `hashed` has no checksum of its host.
            Action<string,string,string,bool,(string Name,byte[] Data)[]> offer=(id,tag,text,hashed,assets)=>{
                foreach(var a in assets) lock(served) served[a.Name]=a.Data;
                entries.RemoveAll(x=>x.StartsWith("{\"id\":\""+id+"\"",StringComparison.Ordinal));
                entries.Add("{\"id\":\""+id+"\",\"name\":\""+id+"\",\"repo\":\"someone/"+id+"\",\"category\":\"fun\",\"listedAt\":\"2026-12-25\",\"body\":"+JsonSerializer.Serialize(text)+",\"works\":[{\"build\":\"cnf\",\"name\":\"LarpCity\",\"yes\":3,\"n\":3}],\"gh\":{\"release\":{\"tag\":\""+tag+"\"}}}");
                Install.Write(Path.Combine(catalog,"mods.json"),"{\"mods\":["+String.Join(",",entries)+"]}");
                Install.Write(Path.Combine(catalog,"releases",CacheName("github|someone/"+id)+".json"),"[{\"tag_name\":\""+tag+"\",\"assets\":["+String.Join(",",assets.Select(a=>"{\"name\":\""+a.Name+"\",\"size\":"+a.Data.Length+(hashed?",\"digest\":\"sha256:"+Sha(a.Data)+"\"":"")+",\"browser_download_url\":\"https://github.com/x/"+a.Name+"\"}"))+"]}]");
            };
            byte[] exe=Encoding.ASCII.GetBytes("MZ inert");
            // The words of ExtendedShops, GTA6 Wheel and Remove Honor, with files of the same shapes.
            offer("shops","v1","1. Unzip it.\n2. Copy the folders.\n3. Start the game, pick a preset and a shop.",true,new[]{ ("Shops-1.zip",Zip(("plugins/Shops.asi","asi"),("plugins/Shops/converter/Shops Converter.exe","exe"),("scripts/shops.luau","x"))) });
            offer("wheel","v1","Put it in mods. Start the game.\n\n[Docs & Server Browser](https://example.org)",true,new[]{ ("wheel.dll",Encoding.ASCII.GetBytes("dll")) });
            offer("vise","v1.0.1","Runs plugins.",true,new[]{ ("VISE-Manager-1.0.1-windows-x64.zip",Zip(("VISE-Manager.exe","exe"))), ("VISE-Runner-Bundle-1.0.1-windows-x64.zip",Zip(("VISE/vise_core.dll","core"),("VISE/vise.ini","[vise]\n"))) });
            offer("trainer","v1","Standalone launcher. It launches the game.",true,new[]{ ("larp-trainer.exe",exe) });
            offer("setup","v1","Run the installer.",true,new[]{ ("My-Setup.exe",exe) }); offer("setup-other-host","v1","Run the installer.",false,new[]{ ("Other-Setup.exe",exe) });
            offer("emotes","v1","Emotes for VISE.",true,new[]{ ("emotes.zip",Zip(("plugins/emotes.asi","asi"),("scripts/emotes.luau","luau"),("scripts/lib/a.luau","a"))) });
            offer("menu","v1","A menu.",true,new[]{ ("menu-larp.zip",Zip(("INSTALL.txt","read me"),("bin/xinput1_4.dll","loader"),("mods/Menu.asi","asi"),("mods/ViceHook.dll","hook"))) });
            offer("kit","v1","A kit.",true,new[]{ ("Kit.zip",Zip(("App.exe","exe"))), ("Kit-game-files.zip",Zip(("mods/Kit.asi","asi"))) });
            offer("leonida-shiftworks","v1","A plate.",true,new[]{ ("ShiftWorks.asi",Encoding.ASCII.GetBytes("asi")), ("lsw-chrome.zip",Zip(("lsw-chrome/a.png","a"),("lsw-chrome/b.png","b"))) });
            offer("covers","v1","A radio.",true,new[]{ ("Radio.asi",Encoding.ASCII.GetBytes("asi")), ("cover.ztd",new byte[]{1,2}), ("SHA256SUMS.txt",new byte[]{1}), ("Radio-linux.zip",Zip(("a","b"))), ("Radio-Setup.exe",exe) });
            offer("penguin","v1","Works on Windows and Linux.",true,new[]{ ("penguin-PengVIn.zip",Zip(("mods/a.asi","a"))), ("SHA256SUMS.txt",new byte[]{1}) });
            offer("words","v1","A native Linux port exists too. Server only features are off.",true,new[]{ ("words-win64.zip",Zip(("mods/words.asi","a"))), ("words-linux.zip",Zip(("mods/words.so","a"))) });

            var mods=new ModManager(install,()=>profile,()=>install.Save(profile),()=>false);
            Action again=()=>mods=new ModManager(install,()=>profile,()=>install.Save(profile),()=>false);
            Func<JsonElement> view=()=>JsonSerializer.SerializeToElement(mods.View());
            Func<string> said=()=>view().GetProperty("say").GetProperty("text").GetString();
            Action<System.Threading.Tasks.Task> done=task=>{ task.Wait(); var say=view().GetProperty("say"); Require(say.ValueKind==JsonValueKind.Null || !say.GetProperty("failed").GetBoolean(),said()); };
            Func<string,JsonElement> row=id=>view().GetProperty("installed").EnumerateArray().Single(x=>x.GetProperty("id").GetString()==id);
            Func<string,JsonElement> page=id=>{ mods.Open(id); for(int i=0;i<200 && view().GetProperty("detail").GetProperty("loading").GetBoolean();i++) Thread.Sleep(20); return view().GetProperty("detail"); };
            Func<string,string> at=x=>Path.Combine(mods.Store.Live(profile.ModProfile),x.Replace('/','\\')); Func<string,bool> there=x=>File.Exists(at(x));
            Func<string,string> starts=id=>mods.ActiveCompanions().Where(x=>x.Id==id).Select(x=>x.Mode).SingleOrDefault();

            // Words never make a program of a mod with ordinary files.
            done(mods.Install("shops",null)); Require(there("plugins/Shops.asi") && there("scripts/shops.luau") && there("vise_core.dll") && mods.ActiveCompanions().Count==0,"a readme that says \"Start the game\" took a mod out of the game's folder.");
            done(mods.Install("wheel",null)); Require(there("mods/wheel.dll") && mods.ActiveCompanions().Count==0,"a mod that is one DLL was refused or became a program for its readme's words.");
            // A program with nothing else to it installs, and starts only once the player says so.
            done(mods.Install("trainer",null)); Require(starts("trainer")=="manual" && said().Contains("does not start by itself") && row("trainer").GetProperty("companionMode").GetString()=="manual","Play starts a downloaded program nobody chose to start: "+starts("trainer")+", "+said());
            mods.SetCompanionMode("trainer","before",null); Require(starts("trainer")=="before","the player's choice of when a program starts did not hold.");
            offer("trainer","v2","Standalone launcher.",true,new[]{ ("larp-trainer.exe",Encoding.ASCII.GetBytes("MZ inert 2")) }); again(); done(mods.UpdateAll());
            Require(mods.Active.Find("trainer").Version=="v2" && starts("trainer")=="before","an update forgot when the player wants a program to start.");
            // One that 1.3.62 put in, with a start before the game it worked out from the text, in the profile too.
            string entry=Path.Combine(mods.Store.LibraryRoot,"trainer","v2","mod.json"); var old=new JsonCodec().Deserialize<LibraryMod>(File.ReadAllText(entry)); old.RequestedKind=null; old.CompanionMode="before"; File.WriteAllText(entry,new JsonCodec().Serialize(old));
            mods.Store.Change(profile.ModProfile,p=>p.Find("trainer").CompanionChosen=false); again(); Require(starts("trainer")=="manual","a program an older launcher chose to start still starts by itself.");
            // The files made anew say nothing of that launcher's guess: it stays a guess, in every profile, and a choice stays a choice.
            string first=profile.ModProfile, guessed=mods.Store.Duplicate(first).Id, chose=mods.Store.Duplicate(first).Id; mods.Store.Change(chose,p=>p.Find("trainer").CompanionMode="handoff");
            Func<string,string> modeIn=id=>{ profile.ModProfile=id; string mode=starts("trainer"); profile.ModProfile=first; return mode; };
            Require(modeIn(guessed)=="manual" && modeIn(chose)=="handoff","the two profiles this test needs.");
            done(mods.Install("trainer","v2",ModInstallKind.Installer)); done(mods.Install("trainer","v2",ModInstallKind.Auto));
            Require(starts("trainer")=="manual" && modeIn(guessed)=="manual" && modeIn(chose)=="handoff","applying a type in one profile made Play start a program in another, or lost the player's choice there: "+starts("trainer")+"/"+modeIn(guessed)+"/"+modeIn(chose));
            mods.Store.Change(first,p=>{ p.Find("trainer").CompanionMode="before"; p.Find("trainer").CompanionChosen=false; }); Directory.Delete(Path.Combine(mods.Store.LibraryRoot,"trainer"),true); again(); done(mods.Repair());
            Require(starts("trainer")=="manual","Repair made Play start a program nobody chose to start.");
            foreach(string other in new[]{ guessed,chose }) Directory.Delete(mods.Store.ProfileFolder(other),true);
            Require(ModLayout.Arrange("tool",new[]{"tool-installer.exe","Unlocker.exe"},_=>null,null,ModInstallKind.Companion).ToolExe=="tools/tool/Unlocker.exe","a setup program was taken for the app itself.");
            done(mods.Remove("trainer"));

            // A checksum is only called right when there was one to compare with, on the list as on the mod's page.
            done(mods.Install("setup",null)); Require(said().Contains("matches the checksum its host published"),"a compared installer: "+said());
            var ask=row("setup").GetProperty("installer"); Require(ask.GetProperty("file").GetString()=="My-Setup.exe" && ask.GetProperty("sha256").GetString()==Sha(exe) && ask.GetProperty("said").GetString().Contains("matches") && ask.GetProperty("liveDir").GetString()==mods.Store.Live(profile.ModProfile),"the question before an installer runs lacks the file, its hash or the folder.");
            done(mods.Install("setup-other-host",null)); Require(!said().Contains("verified") && !said().Contains("matches") && row("setup-other-host").GetProperty("installer").GetProperty("said").GetString().Contains("had no checksum"),"an installer without a published checksum is called checked: "+said());
            done(mods.Remove("setup")); done(mods.Remove("setup-other-host"));

            // The type picked by name keeps the mod's own folders.
            foreach(string kind in new[]{ModInstallKind.VisePlugin,ModInstallKind.ViseScript,ModInstallKind.Mods}) {
                done(mods.Install("emotes",null,kind)); Require(there("plugins/emotes.asi") && there("scripts/emotes.luau") && there("scripts/lib/a.luau") && !there("plugins/scripts/emotes.luau") && !there("scripts/plugins/emotes.asi") && !there("mods/plugins/emotes.asi"),"\"Install as\" "+kind+" moved a mod's folders to where nothing loads them.");
            }
            Func<string,string[],string> placed=(kind,files)=>String.Join("|",ModLayout.Arrange("x",files,_=>null,null,kind).Files.Values.OrderBy(v=>v,StringComparer.Ordinal));
            Require(placed(ModInstallKind.VisePlugin,new[]{"Car.asi","Car.ini","README.txt"})=="plugins/Car.asi|plugins/Car.ini" && placed(ModInstallKind.VisePlugin,new[]{"Car.asi","scripts/car.luau"})=="plugins/Car.asi|scripts/car.luau" && placed(ModInstallKind.Mods,new[]{"data/list.txt","mods/x.dat"})=="mods/data/list.txt|mods/x.dat","loose files did not go to the folder the player chose.");
            Require(placed(ModInstallKind.VisePlugin,new[]{"plugins/a.asi","vise_core.dll","plugins/vise-luau.asi"})=="plugins/a.asi" && placed(ModInstallKind.ExtractMods,new[]{"plugins/a.asi"})=="mods/plugins/a.asi","a second VISE was placed, or \"Extract archive to mods/\" is not literal.");
            done(mods.Install("menu",null,ModInstallKind.Mods)); Require(there("mods/Menu.asi") && !there("mods/bin/xinput1_4.dll") && !there("mods/INSTALL.txt"),"picking \"Runtime mod\" put a menu's loader and papers in mods\\.");
            // A wrong type is only taken when it is applied, and Auto brings the mod back.
            done(mods.Install("emotes",null,ModInstallKind.ExtractMods)); Require(there("mods/plugins/emotes.asi") && !there("plugins/emotes.asi") && page("emotes").GetProperty("laidKind").GetString()=="extract-mods","an archive kind is not literal, or not remembered.");
            mods.SetInstallKind("emotes",ModInstallKind.Auto); var detail=view().GetProperty("detail");
            Require(detail.GetProperty("selectedKind").GetString()=="auto" && detail.GetProperty("laidKind").GetString()=="extract-mods" && mods.Active.Find("emotes").InstallKind=="extract-mods","selecting a type counted before it was applied, or the page cannot tell that Auto is not in effect.");
            // Its files gone from this PC: they come back as the player had them.
            string kept=Path.Combine(mods.Store.LibraryRoot,"emotes"); Directory.Delete(kept,true); done(mods.Repair()); Require(there("mods/plugins/emotes.asi") && !there("plugins/emotes.asi"),"Repair forgot the type the player chose.");
            done(mods.Toggle("emotes",false)); Directory.Delete(kept,true); done(mods.Toggle("emotes",true)); Require(there("mods/plugins/emotes.asi") && !there("plugins/emotes.asi"),"turning a mod on again forgot the type the player chose.");
            done(mods.Install("emotes","v1",ModInstallKind.Auto)); Require(there("plugins/emotes.asi") && there("scripts/emotes.luau") && !there("mods/plugins/emotes.asi") && mods.Active.Find("emotes").InstallKind==null && page("emotes").GetProperty("laidKind").GetString()=="auto","Auto did not bring the mod's own layout back.");
            // The same for one an older launcher laid out by a chosen type (its entry does not say so).
            string menu=Path.Combine(mods.Store.LibraryRoot,"menu","v1"); entry=Path.Combine(menu,"mod.json"); old=new JsonCodec().Deserialize<LibraryMod>(File.ReadAllText(entry)); old.RequestedKind=null; old.Files.Add("mods/INSTALL.txt"); File.WriteAllText(Path.Combine(menu,"files","mods","INSTALL.txt"),"x"); File.WriteAllText(entry,new JsonCodec().Serialize(old));
            again(); Require(page("menu").GetProperty("laidKind").GetString()=="mods","a type chosen in an older launcher is taken for Auto.");
            done(mods.Install("menu","v1",ModInstallKind.Auto)); Require(there("mods/Menu.asi") && !there("mods/INSTALL.txt"),"Auto did not replace what an older launcher had laid out.");

            // A mod in two downloads: whole with a recipe, and said without one.
            done(mods.Install("leonida-shiftworks",null)); Require(there("mods/ShiftWorks.asi") && there("mods/lsw-chrome/a.png") && there("mods/lsw-chrome/b.png"),"Shiftworks came without the pictures it draws its plate with.");
            done(mods.Install("covers",null)); var left=page("covers").GetProperty("left").EnumerateArray().Select(x=>x.GetString()).ToArray();
            Require(there("mods/Radio.asi") && left.Length==1 && left[0]=="also in this release: cover.ztd","a file of the release that was not installed is not said: "+String.Join("|",left));
            Refuses("a recipe's extra file left the profile's folder.",()=>ModRecipes.Parse("{\"schema\":1,\"revision\":2,\"mods\":[{\"id\":\"x\",\"assets\":{\"a\":\"../../bin/\"}}]}"));
            // The program of a release only when nothing else of it is the mod.
            done(mods.Install("kit",null)); Require(there("mods/Kit.asi") && mods.ActiveCompanions().Count==0,"a release's program was installed in place of its mod.");

            // Badges: of an installed mod by its files, of others without a word about ReShade or Linux deciding.
            string shops=Path.Combine(mods.Store.LibraryRoot,"shops","v1","mod.json"); old=new JsonCodec().Deserialize<LibraryMod>(File.ReadAllText(shops)); old.InstallKind=old.RequestedKind=null; File.WriteAllText(shops,new JsonCodec().Serialize(old)); again();
            Require(row("shops").GetProperty("kindBadge").GetString()=="VISE plugin","a plugin an older launcher installed is called: "+row("shops").GetProperty("kindBadge").GetString());
            Func<string,JsonElement> card=id=>view().GetProperty("cards").EnumerateArray().Single(x=>x.GetProperty("id").GetString()==id);
            Require(card("penguin").GetProperty("kindBadge").GetString()=="No Windows build" && !card("penguin").GetProperty("installable").GetBoolean(),"a release with only Linux files is offered as one for Windows.");
            Require(card("words").GetProperty("installable").GetBoolean(),"words in a description took the Install button from a mod with Windows files.");
            Func<string,string> badge=text=>ModClassifier.Classify(new CatalogMod { Id="x", Name="X", Body=text }).Badge;
            Require(badge("Calls on your phone. No ReShade required.")=="Runtime mod" && badge("Works alongside **Kerosene** and **OptiScaler / ReShade**")=="Runtime mod" && badge("A preset for ReShade.")=="Proxy / ReShade","a mod that only names ReShade: "+badge("Calls on your phone. No ReShade required."));
            Require(badge("Needs VISE. Ships an .asi.")=="VISE plugin" && badge("Changes logos. VISE required.")=="VISE plugin" && badge("A .asi. No VISE needed.")=="Runtime mod","a mod that needs VISE does not say so on its card.");

            // 1.3.62 installed VISE's Manager as VISE. It is seen, and put right without a click.
            Action wrong=()=>{
                string folder=Path.Combine(mods.Store.LibraryRoot,"vise","v1.0.1"); if(Directory.Exists(folder)) Directory.Delete(folder,true); Install.Write(Path.Combine(folder,"files","tools","vise","VISE-Manager.exe"),"exe");
                Install.Write(Path.Combine(folder,"mod.json"),"{\"Id\":\"vise\",\"Name\":\"VISE\",\"Repo\":\"someone/vise\",\"Version\":\"v1.0.1\",\"Files\":[\"tools/vise/VISE-Manager.exe\"],\"InstallKind\":\"companion\",\"ToolExe\":\"tools/vise/VISE-Manager.exe\",\"CompanionMode\":\"before\"}");
                again(); mods.Store.Sync(mods.Active);
            };
            wrong(); Require(!there("vise_core.dll") && row("vise").GetProperty("absent").GetBoolean() && mods.ActiveCompanions().Count==0,"VISE Manager still passes for VISE.");
            var mending=mods.Mend(); Require(mending!=null,"the wrong VISE is left for the player to find."); done(mending);
            Require(there("vise_core.dll") && !row("vise").GetProperty("absent").GetBoolean() && !File.Exists(Path.Combine(mods.Store.ProfileFolder(profile.ModProfile),"tools","vise","VISE-Manager.exe")) && mods.Mend()==null,"the wrong VISE was not replaced.");
            // Without the right file to be had: said, and not asked for again and again.
            wrong(); lock(served) served.Remove("VISE-Runner-Bundle-1.0.1-windows-x64.zip"); mods.Mend().Wait(); Require(view().GetProperty("say").GetProperty("failed").GetBoolean() && mods.Mend()==null && mods.ActiveCompanions().Count==0,"a repair that failed was not said, or goes on for ever.");
            offer("vise","v1.0.1","Runs plugins.",true,new[]{ ("VISE-Manager-1.0.1-windows-x64.zip",Zip(("VISE-Manager.exe","exe"))) }); again(); mods.Repair().Wait(); Require(view().GetProperty("say").GetProperty("failed").GetBoolean() && !there("tools/vise/VISE-Manager.exe") && row("vise").GetProperty("absent").GetBoolean(),"VISE Manager was installed for want of VISE.");
            Require(ModLayout.Arrange("vise",new[]{"vise_core.dll"},_=>null,null,ModInstallKind.Companion).Refused!=null && ModLayout.Arrange("vise",new[]{"vise_core.dll"},_=>null,null,ModInstallKind.Mods).Refused.Contains("Auto"),"VISE can be put where it does nothing.");
        }

        /// Archives Windows' own tar unpacks: links out of the folder, and more than a drive should take.
        static void Archives(string root) {
            string secret=Path.Combine(root,"secret"); Directory.CreateDirectory(secret); File.WriteAllText(Path.Combine(secret,"save.txt"),"the player's");
            // One header of a tar file: a link by hand, for no right to make one is needed that way.
            Func<string,string,char,byte[]> head=(name,target,type)=>{
                var b=new byte[512]; Action<int,string> put=(i,s)=>Encoding.ASCII.GetBytes(s).CopyTo(b,i);
                put(0,name); put(100,"0000755\0"); put(108,"0000000\0"); put(116,"0000000\0"); put(124,"00000000000\0"); put(136,"00000000000\0"); put(148,"        "); b[156]=(byte)type; put(157,target); put(257,"ustar\000");
                put(148,Convert.ToString(b.Sum(x=>(int)x),8).PadLeft(6,'0')+"\0 "); return b;
            };
            string linked=Path.Combine(root,"linked.tar.gz"), to=Path.Combine(root,"out","linked");
            using(var file=File.Create(linked)) using(var packed=new GZipStream(file,CompressionLevel.Fastest)) { packed.Write(head("mods/x","../../../secret/",'2')); packed.Write(head("mods/a.asi","",'0')); packed.Write(new byte[1024]); }
            Refuses("an archive with a link to a folder of the player was unpacked.",()=>ModCatalog.Unpack(linked,to,CancellationToken.None));
            Require(File.ReadAllText(Path.Combine(secret,"save.txt"))=="the player's","the player's own file was touched.");
            // And should one come out all the same, it is not walked through. (Windows lets only some accounts make links.)
            string walked=Path.Combine(root,"walked"); Directory.CreateDirectory(Path.Combine(walked,"mods")); bool made=true;
            try { Directory.CreateSymbolicLink(Path.Combine(walked,"mods","x"),secret); } catch(Exception e) when(e is IOException || e is UnauthorizedAccessException) { made=false; }
            if(made) { Refuses("a link in an unpacked archive was followed.",()=>ModCatalog.Walk(walked).ToList()); Directory.Delete(Path.Combine(walked,"mods","x")); }
            // 400 MB of zeros in a small archive: stopped on the way, not when it is all on the drive.
            string big=Path.Combine(root,"big.bin"), bomb=Path.Combine(root,"bomb.tar.gz"); to=Path.Combine(root,"out","bomb"); const long size=400L<<20;
            using(var f=File.Create(big)) f.SetLength(size);
            using(var p=System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(Path.Combine(Environment.SystemDirectory,"tar.exe"),"-czf \""+bomb+"\" -C \""+root+"\" big.bin") { UseShellExecute=false, CreateNoWindow=true })) p.WaitForExit();
            File.Delete(big); long most=ModCatalog.MostUnpacked; ModCatalog.MostUnpacked=1<<20;
            try { Refuses("an archive over the limit was unpacked.",()=>ModCatalog.Unpack(bomb,to,CancellationToken.None)); } finally { ModCatalog.MostUnpacked=most; }
            long wrote=Directory.EnumerateFiles(to,"*",SearchOption.AllDirectories).Sum(x=>new FileInfo(x).Length); Require(wrote<size,"an archive over the limit was written to the drive in full before it was refused.");
            Directory.Delete(to,true);
            // A drive with little room takes a mod that fits, and unpacking stops before it fills one. A network path has no number.
            string some=Path.Combine(root,"some.bin"), pack=Path.Combine(root,"some.tar.gz"); using(var f=File.Create(some)) f.SetLength(size);
            using(var p=System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo(Path.Combine(Environment.SystemDirectory,"tar.exe"),"-czf \""+pack+"\" -C \""+root+"\" some.bin") { UseShellExecute=false, CreateNoWindow=true })) p.WaitForExit();
            File.Delete(some); var drive=ModCatalog.FreeOn; int asked=0;
            try {
                foreach(long room in new[]{ 1536L<<20, 300L<<20 }) { ModCatalog.FreeOn=_=>{ asked++; return room; }; to=Path.Combine(root,"out","room"); Require(ModCatalog.Unpack(pack,to,CancellationToken.None).Single()=="some.bin" && asked>1,"a mod that fits was refused on a drive with "+(room>>20)+" MB free, or nobody looked."); Directory.Delete(to,true); asked=0; }
                ModCatalog.FreeOn=_=>asked++==0 ? 1536L<<20 : 100L<<20; to=Path.Combine(root,"out","full"); Refuses("a mod filled the drive.",()=>ModCatalog.Unpack(pack,to,CancellationToken.None));
                ModCatalog.FreeOn=_=>drive("\\\\server\\share\\"); to=Path.Combine(root,"out","net"); Require(ModCatalog.Unpack(pack,to,CancellationToken.None).Single()=="some.bin","a mod cannot be unpacked where Liveleek is on a network path.");
            } finally { ModCatalog.FreeOn=drive; }
            Directory.Delete(Path.Combine(root,"out"),true);
        }

        static void Whole(string root,Dictionary<string,byte[]> served) {
            var install=new Install(root); var profile=new Profile(); bool playing=false;
            string catalog=Path.Combine(root,"mods","catalog");
            // The list, with entries this launcher should leave out and a kind it has never seen.
            Func<string,string,string,string> entry=(id,kind,tag)=>"{\"id\":\""+id+"\",\"name\":\""+id.ToUpperInvariant()+"\",\"repo\":\"someone/"+id+"\",\"category\":\""+kind+"\",\"works\":[{\"build\":\"vodka\",\"name\":\"vodka\",\"yes\":3,\"n\":3}],\"gh\":{\"description\":\"Test\",\"release\":{\"tag\":\""+tag+"\"}},\"unknown\":{\"x\":[1]}}";
            Action<string> list=tag=>Install.Write(Path.Combine(catalog,"mods.json"),"{\"mods\":["+String.Join(",",entry("menu","menus",tag),entry("script","a-new-kind","v1"),entry("other","fun","v1"),entry("vise","hooks","v0.9.5"),
                entry("someone-launcher","launchers","v1"),"{\"id\":\"../bad\",\"repo\":\"a/b\"}","{\"id\":\"nogh\",\"repo\":\"a/b\",\"gh\":null}","7")+"]}");
            list("v1.0");
            var files=new Dictionary<string,byte[]> {
                {"Menu-1.0-larp.zip",Zip(("mods/Menu.asi","menu 1"),("mods/ViceHook.dll","hook"),("mods/Menu/settings.ini","key=F1"),("mods/Menu/list.txt","one"))},
                {"Menu-1.1-larp.zip",Zip(("mods/Menu.asi","menu 1.1"),("mods/ViceHook.dll","hook"),("mods/Menu/settings.ini","key=F2"),("mods/Menu/list.txt","two"))},
                {"Script.zip",Zip(("scripts/hello.luau","print('hi')"))}, {"Other.zip",Zip(("mods/Other.asi","other"),("mods/ViceHook.dll","another hook"))},
                {"VISE.zip",Zip(("VISE/vise_core.dll","core"),("VISE/xinput1_4.dll","proxy"),("VISE/vise.ini","[vise]\ntick_hz = 60\nenable_luau_watch = true\n"),("VISE/plugins/vise-luau.asi","luau"))} };
            foreach(var f in files) served[f.Key]=f.Value;
            Func<string,string,string> release=(tag,name)=>"{\"tag_name\":\""+tag+"\",\"assets\":[{\"name\":\""+name+"\",\"size\":"+files[name].Length+",\"digest\":\"sha256:"+Sha(files[name])+"\",\"browser_download_url\":\"https://github.com/x/"+name+"\"}]}";
            Action<string,string[]> releases=(id,all)=>Install.Write(Path.Combine(catalog,"releases",CacheName("github|"+(id=="vise"?"someone/vise":"someone/"+id))+".json"),"["+String.Join(",",all)+"]");
            releases("menu",new[]{release("v1.1","Menu-1.1-larp.zip"),release("v1.0","Menu-1.0-larp.zip")}); releases("script",new[]{release("v1","Script.zip")}); releases("other",new[]{release("v1","Other.zip")}); releases("vise",new[]{release("v0.9.5","VISE.zip")});

            var mods=new ModManager(install,()=>profile,()=>install.Save(profile),()=>playing);
            Func<JsonElement> view=()=>JsonSerializer.SerializeToElement(mods.View());
            Action<System.Threading.Tasks.Task> done=task=>{ task.Wait(); var say=view().GetProperty("say"); Require(say.ValueKind==JsonValueKind.Null || !say.GetProperty("failed").GetBoolean(),say.ValueKind==JsonValueKind.Null?"":say.GetProperty("text").GetString()); };
            Require(mods.Catalog.Find("script")!=null && mods.Catalog.Find("someone-launcher")==null && mods.Catalog.Find("../bad")==null && mods.Catalog.Find("nogh")!=null && mods.Catalog.Find("reshade")!=null,"the list was read wrongly.");
            Require(view().GetProperty("categories").EnumerateArray().Any(x=>x.GetProperty("id").GetString()=="a-new-kind"),"a new kind of mod is not shown.");

            // First install: a profile is made for it, and its files are where the runtime looks.
            done(mods.Install("menu",null)); string id=profile.ModProfile, live=mods.Store.Live(id); Func<string,string> at=x=>Path.Combine(live,x.Replace('/','\\'));
            Require(mods.Active.Find("menu").Version=="v1.0" && File.ReadAllText(at("mods/Menu.asi"))=="menu 1" && File.ReadAllText(at("mods/Menu/settings.ini"))=="key=F1","the install.");
            // What it needs comes with it, and goes with it.
            done(mods.Install("script",null));
            Require(mods.Active.Find("vise")!=null && mods.Active.Find("vise").Auto && File.Exists(at("scripts/hello.luau")) && File.Exists(at("xinput1_4.dll")),"VISE did not come with a script.");
            // VISE starts scripts only while it watches their folder (26 Dec 2026: a test build switched that off, and every script mod was dead).
            Require(File.ReadAllText(at("vise.ini")).Contains("enable_luau_watch = true"),"VISE would start no script.");
            File.WriteAllText(at("vise.ini"),"[vise]\ntick_hz = 30\nenable_luau_watch = false\n"); mods.Store.Sync(mods.Active);
            Require(File.ReadAllText(at("vise.ini"))=="[vise]\ntick_hz = 30\nenable_luau_watch = true\n","scripts stay switched off in VISE's settings, or another of its settings was lost.");
            done(mods.Remove("script"));
            Require(mods.Active.Find("vise")==null && !File.Exists(at("vise_core.dll")) && !Directory.Exists(at("scripts")) && File.Exists(at("mods/Menu.asi")),"the removal.");
            // The player's settings: kept while the mod is off, over an update, and out of the library.
            File.WriteAllText(at("mods/Menu/settings.ini"),"key=F9 mine"); File.WriteAllText(at("mods/Menu/save.dat"),"made by the mod");
            done(mods.Toggle("menu",false));
            Require(!File.Exists(at("mods/Menu.asi")) && !File.Exists(at("mods/Menu/settings.ini")) && File.Exists(at("mods/Menu/save.dat")),"turning a mod off.");
            done(mods.Toggle("menu",true));
            Require(File.ReadAllText(at("mods/Menu/settings.ini"))=="key=F9 mine" && File.ReadAllText(mods.Store.Library("menu","v1.0").PathOf("mods/Menu/settings.ini"))=="key=F1","settings were lost when a mod was turned off and on.");
            Require(ModManager.UpdateFor(mods.Catalog.Find("menu"),"v1.0")==null,"an update before there is one.");
            string code=mods.Share();
            list("v1.1"); mods=new ModManager(install,()=>profile,()=>install.Save(profile),()=>playing);
            Require(view().GetProperty("installed")[0].GetProperty("update").GetString()=="v1.1","the update is not offered.");
            done(mods.UpdateAll());
            Require(mods.Active.Find("menu").Version=="v1.1" && File.ReadAllText(at("mods/Menu.asi"))=="menu 1.1" && File.ReadAllText(at("mods/Menu/list.txt"))=="two","the update.");
            Require(File.ReadAllText(at("mods/Menu/settings.ini"))=="key=F9 mine" && File.ReadAllText(at("mods/Menu/settings.ini.new"))=="key=F2","settings over an update.");
            done(mods.Install("menu","v1.0")); Require(File.ReadAllText(at("mods/Menu.asi"))=="menu 1" && mods.Active.Find("menu").Previous=="v1.1","going back a version.");
            // A second copy of one DLL is said, not hidden.
            done(mods.Install("other",null)); Require(view().GetProperty("clashes").GetArrayLength()==1,"a clash was not reported.");
            done(mods.Remove("other")); Require(File.ReadAllText(at("mods/ViceHook.dll"))=="hook","the other mod's DLL did not come back.");
            done(mods.Install("menu","v1.1"));

            // A code gives the versions it was made with, not the latest ones, and each can then be updated.
            Require(!code.Contains(Environment.UserName,StringComparison.OrdinalIgnoreCase) && ModCode.Read(code).Mods[0].Version=="v1.0","the code.");
            mods.ReadCode("  "+code.Insert(20,"\r\n")+" "); done(mods.UseCode());
            Require(profile.ModProfile!=id && mods.Active.Name=="My mods 2" && mods.Active.Find("menu").Version=="v1.0" && File.ReadAllText(Path.Combine(mods.Store.Live(profile.ModProfile),"mods","Menu","settings.ini"))=="key=F1","a code did not give its own versions, or carried settings.");
            Require(view().GetProperty("installed")[0].GetProperty("update").GetString()=="v1.1","a mod from a code cannot be updated.");
            foreach(string bad in new[]{"",code.Substring(0,code.Length-4),code.Replace("LIVELEEK1","LIVELEEK2"),code.Substring(0,30)+(code[30]=='A'?'B':'A')+code.Substring(31)}) Refuses("a damaged code was read.",()=>ModCode.Read(bad));
            Func<string,string,string,string> made=(mod,version,file)=>ModCode.Write(new SharedProfile { Name="x", Mods={ new SharedMod { Id=mod, Version=version, Enabled=true, Assets={ new ModAsset { Name=file, Sha256=new string('a',64) } } } } });
            Refuses("a code left the mods folder.",()=>ModCode.Read(made("../x","v1","a.zip"))); Refuses("a code left the mods folder.",()=>ModCode.Read(made("menu","..\\v1","a.zip"))); Refuses("a code left the mods folder.",()=>ModCode.Read(made("menu","v1","../a.zip")));
            // Another file under the same name is refused.
            mods.ReadCode(made("script","v1","Script.zip")); mods.UseCode().Wait();
            Require(view().GetProperty("say").GetProperty("failed").GetBoolean() && mods.Active.Mods.Count==0 && mods.Store.Library("script","v1")==null,"a file with another SHA-256 was installed.");
            served["Evil.zip"]=Zip(("mods/ok.asi","x"),("../../bin/larp.exe","evil")); files["Evil.zip"]=served["Evil.zip"];
            releases("other",new[]{release("v2","Evil.zip")}); mods.Install("other","v2").Wait();
            Require(mods.Store.Library("other","v2")==null && !Directory.EnumerateFiles(root,"larp.exe",SearchOption.AllDirectories).Any(),"a zip left its folder.");

            // While the game runs, its folder is left alone; the next start brings it up to date.
            profile.ModProfile=id; playing=true; mods.Install("script",null).Wait(); Require(mods.Active.Find("script")!=null && !File.Exists(at("scripts/hello.luau")),"a running game's folder was changed.");
            playing=false; mods.Store.Sync(mods.Active); Require(File.Exists(at("scripts/hello.luau")),"the next start did not place the mod.");
            var copy=mods.Store.Duplicate(id); mods.Store.Sync(copy); mods.Store.Rename(copy.Id,"  Race\tnight  ");
            Require(File.ReadAllText(Path.Combine(mods.Store.Live(copy.Id),"mods","Menu","settings.ini"))=="key=F9 mine" && mods.Store.Profile(copy.Id).Name=="Race night","a duplicate lost settings or its name.");
            // The same for a mod that is off: what waits for it, and the file it had made itself.
            string made_=at("mods/Menu/own.ini"); File.WriteAllText(made_,"own = 1");
            mods.Store.Sync(mods.Store.Change(id,x=>x.Find("menu").Enabled=false));
            var off=mods.Store.Duplicate(id); mods.Store.Sync(mods.Store.Change(off.Id,x=>x.Find("menu").Enabled=true));
            Require(File.ReadAllText(Path.Combine(mods.Store.Live(off.Id),"mods","Menu","settings.ini"))=="key=F9 mine" && File.ReadAllText(Path.Combine(mods.Store.Live(off.Id),"mods","Menu","own.ini"))=="own = 1","a duplicate lost the settings of a mod that is off.");
            mods.Store.Sync(mods.Store.Change(id,x=>x.Find("menu").Enabled=true)); Require(File.ReadAllText(at("mods/Menu/settings.ini"))=="key=F9 mine","duplicating took the settings from the first profile.");
            Directory.Delete(mods.Store.ProfileFolder(off.Id),true); File.Delete(made_);
            File.WriteAllText(at("load-report.json"),"{\"done\":false,\"files\":[{\"file\":\"mods/ViceHook.dll\",\"state\":\"loaded\"},{\"file\":\"mods/Menu.asi\",\"state\":\"loading\"}]}");
            Require(view().GetProperty("installed").EnumerateArray().Single(x=>x.GetProperty("id").GetString()=="menu").GetProperty("problem").GetString().Contains("closed while"),"the mod that ended the game is not named.");
            // The page reads profiles while the worker writes them, and one that cannot be read keeps its mods' files.
            var writing=System.Threading.Tasks.Task.Run(()=>{ for(int i=0;i<150;i++) mods.Store.Change(id,x=>x.Find("menu").Previous=i%2==0?"v1.0":null); });
            while(!writing.IsCompleted) { int there=mods.Store.Profiles().Count; Require(there==4,"a profile vanished while it was saved: "+there); }
            writing.Wait(); string damaged=Path.Combine(mods.Store.ProfileFolder(id),"profile.json"), whole=File.ReadAllText(damaged);
            foreach(var other in mods.Store.Profiles().Where(x=>x.Id!=id)) mods.Store.Change(other.Id,x=>x.Mods.Clear());
            File.WriteAllText(damaged,"{"); mods.Store.Tidy(); File.WriteAllText(damaged,whole);
            Require(mods.Store.Library("menu","v1.1")!=null,"a damaged profile cost its mods' files.");
            // ReShade comes as a setup program with a zip at its end; it is unpacked, never run.
            string setup=Path.Combine(root,"setup.exe"); File.WriteAllBytes(setup,Encoding.ASCII.GetBytes("MZ stub PK\u0003\u0004 not yet ").Concat(Zip(("ReShade32.dll","32"),("ReShade64.dll","64"))).ToArray());
            var reshade=mods.Catalog.Find("reshade"); var inside=ModCatalog.Unpack(setup,Path.Combine(root,"setup"),CancellationToken.None);
            Require(String.Join(",",ModStore.Lay(reshade,inside,root,null).Files.Select(x=>x.Key+">"+x.Value))=="ReShade64.dll>dxgi.dll","ReShade was not taken from its setup.");
            Launch(install,profile,id);
            Settings(Path.Combine(root,"settings"));
        }
        /// 1.3.58: the settings files of a mod (list, read, save, default) and the player's name in
        /// multiplayer mods. Made-up files under the places the real mods use.
        static void Settings(string root) {
            var install=new Install(root); var profile=new Profile(); bool playing=false;
            var mods=new ModManager(install,()=>profile,()=>install.Save(profile),()=>playing);
            var made=mods.Store.Create("Settings"); profile.ModProfile=made.Id;
            Action<string,string,(string Place,byte[] Data)[]> add=(mod,name,files)=>{
                string folder=Path.Combine(mods.Store.LibraryRoot,mod,"v1");
                foreach(var f in files) { string to=Path.Combine(folder,"files",f.Place.Replace('/','\\')); Directory.CreateDirectory(Path.GetDirectoryName(to)); File.WriteAllBytes(to,f.Data); }
                Install.Write(Path.Combine(folder,"mod.json"),new JsonCodec().Serialize(new LibraryMod { Id=mod, Name=name, Version="v1", Repo="someone/"+mod, Files=files.Select(f=>f.Place).ToList(), Needs=new List<string>(), Assets=new List<ModAsset>(), LeftOut=new List<string>() }));
                mods.Store.Change(made.Id,x=>x.Mods.Add(new ProfileMod { Id=mod, Name=name, Version="v1", Enabled=true }));
            };
            Func<string,byte[]> text=x=>new UTF8Encoding(false).GetBytes(x);
            add("menu","Menu",new[]{ ("mods/Cars.asi",text("asi")), ("mods/Cars.ini",text("; keys\r\nmenu = F5\r\n")), ("mods/Cars/bom.ini",new byte[]{0xEF,0xBB,0xBF}.Concat(text("a=1\n")).ToArray()),
                ("mods/Cars/old.cfg",new byte[]{(byte)'n',(byte)'=',0xE9,(byte)'\n'}), ("mods/Cars/binary.ini",new byte[]{1,0,2}), ("mods/Cars/locales/de.ini",text("x=1")), ("mods/Cars/items.txt",text("x")),
                ("mods/Cars/README.ini",text("x")), ("mods/Cars/resource.toml",text("x")), ("mods/Cars/big.json",new byte[ModStore.ConfigLimit+1]) });
            add("kerosene-multiplayer","Kerosene-multiplayer",new[]{ ("mods/Multi.asi",text("asi")), ("mods/Multi/settings.ini",text("# Shown to the other players\nenabled=0\nname=\nmax_players=8\n")) });
            add("menyoo-dx12","menyoo-dx12",new[]{ ("mods/MenyooDX12.dll",text("dll")), ("mods/menyooStuff/Cards/x.png",text("png")) });
            add("verity-online","Duomp",new[]{ ("mods/duomp.dll",text("dll")) });
            add("revivedmp","ReVIvedMP",new[]{ ("mods/revived.dll",text("dll")) });
            Func<ModProfile> now=()=>mods.Store.Profile(made.Id); string live=mods.Store.Live(made.Id);
            Func<string,string> at=x=>Path.Combine(live,x.Replace('/','\\')); 
            Func<string,string[]> kept=x=>mods.Store.ConfigBackups(made.Id,x).Select(File.ReadAllText).ToArray();
            mods.Store.Sync(now());
            // The list: settings only, those the mod wrote itself first, another mod's never.
            File.WriteAllText(at("mods/Cars.json"),"{}"); File.WriteAllText(at("mods/Cars/state.ini"),"s=1"); File.WriteAllText(at("mods/Stranger.ini"),"s=1");
            Func<string,string> list=mod=>String.Join("|",mods.Store.Configs(now(),mod).Select(x=>x.Place+(x.Shipped?"":"*")));
            Require(list("menu")=="mods/Cars.json*|mods/Cars/state.ini*|mods/Cars.ini|mods/Cars/binary.ini|mods/Cars/bom.ini|mods/Cars/old.cfg","the settings files listed: "+list("menu"));
            Require(list("verity-online")=="" && list("kerosene-multiplayer")=="mods/Multi/settings.ini","another mod's settings are listed.");
            // Saving keeps line endings, the byte-order mark and an old code page, and every version before it.
            var read=mods.Store.ReadConfig(now(),"menu","mods/Cars.ini"); Require(read.Text=="; keys\nmenu = F5\n","a settings file was read wrongly.");
            Require(!mods.Store.SaveConfig(now(),"menu","mods/Cars.ini",read.Text) && kept("mods/Cars.ini").Length==0,"an unchanged file was written.");
            Require(mods.Store.SaveConfig(now(),"menu","mods/Cars.ini","; keys\nmenu = F6\n") && File.ReadAllText(at("mods/Cars.ini"))=="; keys\r\nmenu = F6\r\n" && kept("mods/Cars.ini").Single()=="; keys\r\nmenu = F5\r\n","a settings file did not save with its line endings and a copy of what it was.");
            mods.Store.SaveConfig(now(),"menu","mods/Cars/bom.ini","a=é\n"); Require(File.ReadAllBytes(at("mods/Cars/bom.ini")).SequenceEqual(new byte[]{0xEF,0xBB,0xBF}.Concat(text("a=é\n"))),"a byte-order mark was lost.");
            Require(mods.Store.ReadConfig(now(),"menu","mods/Cars/old.cfg").Text=="n=é\n","a file that is not UTF-8 was read wrongly.");
            mods.Store.SaveConfig(now(),"menu","mods/Cars/old.cfg","n=éa\n"); Require(File.ReadAllBytes(at("mods/Cars/old.cfg")).SequenceEqual(new byte[]{(byte)'n',(byte)'=',0xE9,(byte)'a',(byte)'\n'}),"a file that is not UTF-8 changed its encoding.");
            Refuses("a character the file cannot hold was saved.",()=>mods.Store.SaveConfig(now(),"menu","mods/Cars/old.cfg","n=\u4e2d\n"));
            Refuses("a file that is not text was opened.",()=>mods.Store.ReadConfig(now(),"menu","mods/Cars/binary.ini"));
            foreach(string bad in new[]{"../profile.json","mods/Cars.asi","mods/Stranger.ini","mods/Multi/settings.ini","mods/Cars/big.json",null}) Refuses("a file that is not this mod's settings was opened: "+bad,()=>mods.Store.ReadConfig(now(),"menu",bad));
            // A saved file is the player's: it stays over a sync and while the mod is off, until its default is put back.
            Require(mods.Store.Configs(now(),"menu").Single(x=>x.Place=="mods/Cars.ini").Changed,"a saved file does not count as changed.");
            mods.Store.Sync(now()); mods.Toggle("menu",false).Wait(); Require(list("menu")=="" && !File.Exists(at("mods/Cars.ini")),"a mod that is off still lists settings.");
            mods.Toggle("menu",true).Wait(); Require(File.ReadAllText(at("mods/Cars.ini")).Contains("F6"),"a saved settings file was lost when its mod was turned off and on.");
            mods.Store.DefaultConfig(now(),"menu","mods/Cars.ini");
            Require(File.ReadAllText(at("mods/Cars.ini")).Contains("F5") && kept("mods/Cars.ini").Length==2 && kept("mods/Cars.ini").Any(x=>x.Contains("F6")) && !mods.Store.Configs(now(),"menu").Single(x=>x.Place=="mods/Cars.ini").Changed,"the default did not come back, or the player's version was not kept.");
            Require(File.ReadAllText(mods.Store.Library("menu","v1").PathOf("mods/Cars.ini")).Contains("F5"),"the library's copy was written.");
            Refuses("a file the mod did not ship was given a default.",()=>mods.Store.DefaultConfig(now(),"menu","mods/Cars.json"));
            Versions(mods,now,at,kept);
            // The page's view, and nothing written while the game runs.
            mods.Open("menu"); mods.Config("menu",null);
            Func<JsonElement> config=()=>JsonSerializer.SerializeToElement(mods.View()).GetProperty("detail").GetProperty("config");
            Require(config().GetProperty("files").GetArrayLength()==6 && config().GetProperty("place").GetString()=="mods/Cars.json" && config().GetProperty("text").GetString()=="{}" && config().GetProperty("names").ValueKind==JsonValueKind.Null,"the settings files are not shown.");
            mods.ConfigSave("menu","mods/Cars.json","{\"a\":1}"); Require(config().GetProperty("text").GetString()=="{\"a\":1}","the saved text is not shown.");
            // Written by the mod after it was opened: refused once, shown as it is now, then saved.
            File.WriteAllText(at("mods/Cars.json"),"{\"mod\":1}"); Refuses("a file the mod had written was replaced unseen.",()=>mods.ConfigSave("menu","mods/Cars.json","{\"a\":2}"));
            Require(File.ReadAllText(at("mods/Cars.json"))=="{\"mod\":1}" && config().GetProperty("text").GetString()=="{\"mod\":1}","the mod's version is not shown."); mods.ConfigSave("menu","mods/Cars.json","{\"a\":2}"); Require(File.ReadAllText(at("mods/Cars.json"))=="{\"a\":2}","the second save.");
            playing=true; Refuses("a settings file was saved while the game runs.",()=>mods.ConfigSave("menu","mods/Cars.json","{}")); Refuses("a default was put back while the game runs.",()=>mods.ConfigDefault("menu","mods/Cars.ini")); playing=false;
            Names(install,profile,mods,now,at);
        }
        /// Every version a Save or Restore default replaced is kept under its own name: what the
        /// page promised to keep is never written over, whatever is saved afterwards.
        static void Versions(ModManager mods,Func<ModProfile> now,Func<string,string> at,Func<string,string[]> kept) {
            const string place="mods/Cars.ini"; string file=at(place);
            Action<string> save=text=>Require(mods.Store.SaveConfig(now(),"menu",place,text),"a save was not made: "+text);
            // The player's version, gone back to the default, and then saved over: still there.
            save("mine = 1\n"); mods.Store.DefaultConfig(now(),"menu",place); save("other = 1\n"); save("other = 2\n");
            Require(kept(place).Contains("mine = 1\r\n") && kept(place).Contains("other = 1\r\n"),"a save after Restore default lost the version that was kept.");
            // Many saves push out old saves only, never what Restore default replaced.
            for(int i=0;i<ModStore.BackupsKept+5;i++) save("n = "+i+"\n");
            Require(kept(place).Contains("mine = 1\r\n") && kept(place).Contains("n = "+(ModStore.BackupsKept+3)+"\r\n") && !kept(place).Contains("other = 1\r\n") &&
                mods.Store.ConfigBackups(now().Id,place).Count(x=>!x.EndsWith("-before-default"))==ModStore.BackupsKept,"the versions kept: "+kept(place).Length);
            // Read-only: refused in words, nothing changed; and once the mark is gone it works as before.
            string[] before=kept(place); string text=File.ReadAllText(file);
            File.SetAttributes(file,FileAttributes.ReadOnly);
            string said=null; try { mods.Store.SaveConfig(now(),"menu",place,"x = 1\n"); } catch(InvalidOperationException e) { said=e.Message; }
            Refuses("the default went over a read-only file.",()=>mods.Store.DefaultConfig(now(),"menu",place));
            Require(said!=null && said.Contains("read-only") && File.ReadAllText(file)==text && kept(place).SequenceEqual(before),"a read-only settings file: "+said);
            File.SetAttributes(file,FileAttributes.Normal); save("x = 1\n"); save("x = 2\n"); Require(kept(place).Contains("x = 1\r\n"),"a read-only file broke the versions kept for good.");
            // Open in another program: not saved, and no version is lost or made up.
            before=kept(place);
            using(new FileStream(file,FileMode.Open,FileAccess.Read,FileShare.Read)) Refuses("a file another program holds was saved.",()=>mods.Store.SaveConfig(now(),"menu",place,"x = 3\n"));
            Require(File.ReadAllText(file)=="x = 2\r\n" && kept(place).SequenceEqual(before) && Directory.GetFiles(Path.GetDirectoryName(file),"*.tmp").Length==0,"a save that failed changed something.");
            // No room for a version (its folder's name is taken by a file): the file stays as it is.
            string versions=Path.Combine(mods.Store.ProfileFolder(now().Id),"config-backups","mods"), away=versions+"-away";
            Directory.Move(versions,away); File.WriteAllText(versions,"x");
            Refuses("a file was saved without keeping the version before.",()=>mods.Store.SaveConfig(now(),"menu",place,"x = 3\n"));
            Require(File.ReadAllText(file)=="x = 2\r\n","a file whose version could not be kept was written."); File.Delete(versions); Directory.Move(away,versions);
            // A file with two kinds of line end is not rewritten for nothing.
            byte[] mixed=new UTF8Encoding(false).GetBytes("a=1\r\nb=2\nc=3\r\n"); File.WriteAllBytes(file,mixed);
            Require(!mods.Store.SaveConfig(now(),"menu",place,mods.Store.ReadConfig(now(),"menu",place).Text) && File.ReadAllBytes(file).SequenceEqual(mixed),"a file with mixed line ends was rewritten though nothing was changed.");
            mods.Store.DefaultConfig(now(),"menu",place);
        }
        static void Names(Install install,Profile profile,ModManager mods,Func<ModProfile> now,Func<string,string> at) {
            // One line of a settings file, wherever it stands; every other line stays.
            Require(ModIni.Set("# c\nname=\nx=1\n",null,"name","Vice")=="# c\nname=Vice\nx=1\n" && ModIni.Set("[coop]\nplayer_name = Old\n[x]\nplayer_name = keep\n","coop","player_name","New")=="[coop]\nplayer_name = New\n[x]\nplayer_name = keep\n","a line was not set in place.");
            Require(ModIni.Set("[a]\nb = 1\n","coop","player_name","New")=="[a]\nb = 1\n\n[coop]\nplayer_name = New\n" && ModIni.Set("[coop]\nport = 1\n\n[x]\ny = 2\n","coop","player_name","New")=="[coop]\nport = 1\nplayer_name = New\n\n[x]\ny = 2\n","a missing key went to the wrong place.");
            Require(ModIni.Set("","coop","player_name","New")=="[coop]\nplayer_name = New\n" && ModIni.Set("x=1",null,"name","New")=="x=1\nname=New\n" && ModIni.Get("; name=no\n[a]\nname=\"Quoted\"\n","a","name")=="Quoted" && ModIni.Get("[a]\nname=x\n","b","name")==null,"a settings line was read or added wrongly.");
            Require(ModNames.Rules.Select(x=>x.Mod).Distinct().Count()==ModNames.Rules.Length && ModNames.Rules.All(x=>(x.Env==null)!=(x.Anchor==null)),"the name rules.");
            foreach(var rule in ModNames.Rules) Require(rule.As("Vice City 86")!=null && rule.As("Vice City 86").Length<=20,"a name rule: "+rule.Mod);
            // At a start: a file the mod has made gets the name; one it has not made is not created.
            Directory.CreateDirectory(Path.GetDirectoryName(at("mods/menyooStuff/menyooConfig.ini")));
            File.WriteAllText(at("mods/menyooStuff/menyooConfig.ini"),"[ui]\r\nscale = 1\r\n[coop]\r\nport = 1\r\nplayer_name = Player\r\n");
            var changed=mods.Store.WriteNames(now(),"Vice City 86");
            Require(String.Join("|",changed.OrderBy(x=>x,StringComparer.Ordinal))=="Kerosene-multiplayer|menyoo-dx12" && File.ReadAllText(at("mods/Multi/settings.ini")).Contains("\nname=Vice_City_86\nmax_players=8\n") &&
                File.ReadAllText(at("mods/menyooStuff/menyooConfig.ini"))=="[ui]\r\nscale = 1\r\n[coop]\r\nport = 1\r\nplayer_name = Vice City 86\r\n" && !File.Exists(at("mods/duomp/online.ini")),"the player's name in the mods' files: "+String.Join("|",changed));
            Require(mods.Store.WriteNames(now(),"Vice City 86").Count==0 && mods.Store.WriteNames(now(),"").Count==0,"a name that is there already was written again.");
            // The launcher's own write: no version is kept for it, and a shipped file nobody had
            // changed still counts as unchanged, so that an update of the mod brings its new settings.
            Require(mods.Store.ConfigBackups(now().Id,"mods/Multi/settings.ini").Count==0 && !mods.Store.Configs(now(),"kerosene-multiplayer").Single().Changed,"the name made a shipped settings file count as changed.");
            // Only the name's characters change: line ends that are mixed, quotes and a comment stay.
            Require(ModIni.Change("a=1\r\nname = \"Old\"  ; shown to others\nb=2\r\n",null,"name","New")=="a=1\r\nname = \"New\"  ; shown to others\nb=2\r\n","more than the name was changed.");
            File.WriteAllText(at("mods/menyooStuff/menyooConfig.ini"),"[coop]\r\nport = 1\nplayer_name = Player\r\nend = 1\n"); mods.Store.WriteNames(now(),"Vice City 86");
            Require(File.ReadAllText(at("mods/menyooStuff/menyooConfig.ini"))=="[coop]\r\nport = 1\nplayer_name = Vice City 86\r\nend = 1\n","the name rewrote the file's line ends.");
            // A name the game refuses goes to no mod.
            foreach(string bad in new[]{ "9 lives","na\"me","Abcdefghijklmnop" }) Require(mods.Store.WriteNames(now(),bad).Count==0 && ModNames.Environment(now(),bad).Count==0,"a name the game refuses went to the mods: "+bad);
            // One file that cannot be written does not keep the name from the others.
            var failed=new List<string>(); File.SetAttributes(at("mods/Multi/settings.ini"),FileAttributes.ReadOnly);
            Require(mods.Store.WriteNames(now(),"Raul",failed).SequenceEqual(new[]{ "menyoo-dx12" }) && failed.SequenceEqual(new[]{ "Kerosene-multiplayer" }) && File.ReadAllText(at("mods/menyooStuff/menyooConfig.ini")).Contains("player_name = Raul"),"one bad file stopped the other names: "+String.Join("|",failed));
            File.SetAttributes(at("mods/Multi/settings.ini"),FileAttributes.Normal);
            Require(mods.Store.NamesHeld(now()).Count==2,"the mods that hold a name are not known."); mods.Store.WriteNames(now(),"Vice City 86");
            Require(mods.Store.WriteNames(now(),"V").Count==1 && File.ReadAllText(at("mods/Multi/settings.ini")).Contains("name=Vice_City_86"),"a name too short for a mod was given to it.");
            // Shown on the mod's page, with what it says now.
            profile.Advanced[Launcher.NameKey]="Lucia"; mods.Open("verity-online"); mods.Config("verity-online",null);
            Func<JsonElement> names=()=>JsonSerializer.SerializeToElement(mods.View()).GetProperty("detail").GetProperty("config").GetProperty("names");
            Require(names().GetProperty("place").GetString()=="mods/duomp/online.ini" && names().GetProperty("now").ValueKind==JsonValueKind.Null && names().GetProperty("fits").GetString()=="Lucia","a mod without its file yet.");
            Refuses("a name went into a file the mod has not made.",()=>mods.ConfigName("verity-online"));
            Directory.CreateDirectory(Path.GetDirectoryName(at("mods/duomp/online.ini"))); File.WriteAllText(at("mods/duomp/online.ini"),"name=Player\nlook=0\n");
            mods.ConfigName("verity-online"); Require(File.ReadAllText(at("mods/duomp/online.ini"))=="name=Lucia\nlook=0\n" && names().GetProperty("now").GetString()=="Lucia","the name did not reach the mod's file.");
            // With the switch off, a name given by hand is the player's own change: nothing would write
            // it again, so it is kept over an update and while the mod is off.
            string multi=at("mods/Multi/settings.ini"); Func<bool> counts=()=>mods.Store.Configs(now(),"kerosene-multiplayer").Single().Changed;
            Action<bool> turn=on=>mods.Store.Sync(mods.Store.Change(now().Id,x=>x.Find("kerosene-multiplayer").Enabled=on));
            mods.ConfigName("kerosene-multiplayer"); Require(!counts() && File.ReadAllText(multi).Contains("name=Lucia"),"a name the launcher keeps writing made the file count as changed.");
            mods.Store.DefaultConfig(now(),"kerosene-multiplayer","mods/Multi/settings.ini"); profile.NameInMods=false;
            mods.ConfigName("kerosene-multiplayer"); Require(counts(),"a name given by hand does not count as a change of the player's.");
            turn(false); Require(!File.Exists(multi),"the file of a mod that is off stayed."); turn(true);
            Require(File.ReadAllText(multi).Contains("name=Lucia"),"a name given by hand was lost when the mod was turned off and on."); profile.NameInMods=true;
            // A read-only mark does not stop the next start: unchanged, the file goes and comes back.
            mods.Store.DefaultConfig(now(),"kerosene-multiplayer","mods/Multi/settings.ini"); File.SetAttributes(multi,FileAttributes.ReadOnly);
            turn(false); Require(!File.Exists(multi),"a read-only file of a mod that is off stayed."); turn(true); Require(File.Exists(multi) && !counts(),"a file that had been read-only did not come back.");
            // By a variable: only for a mod that is on, with the switch on and a name set.
            Directory.CreateDirectory(install.Shaders); File.WriteAllText(install.Runtime,"inert"); File.WriteAllText(Path.Combine(install.Shaders,"t.dxil"),"inert");
            string game=Path.Combine(install.Root,"game"); Directory.CreateDirectory(game); File.WriteAllText(Path.Combine(game,Install.GameName),"inert"); profile.Game=game;
            Func<string,string> set=key=>{ var env=install.StartInfo(profile).EnvironmentVariables; return env.ContainsKey(key) ? env[key] : null; };
            Require(set("REVIVED_NAME")=="Lucia" && set("VIMP_NAME")==null && set(Launcher.NameKey)=="Lucia","the name's variables.");
            profile.NameInMods=false; Require(set("REVIVED_NAME")==null && set(Launcher.NameKey)=="Lucia","the switch for mods' names."); profile.NameInMods=true;
            mods.Store.Change(now().Id,x=>x.Find("revivedmp").Enabled=false); Require(set("REVIVED_NAME")==null,"a mod that is off got the name.");
            mods.Store.Change(now().Id,x=>x.Find("revivedmp").Enabled=true); profile.ModsEnabled=false; Require(set("REVIVED_NAME")==null,"the name went to mods that are switched off."); profile.ModsEnabled=true;
            Require(new JsonCodec().Deserialize<Profile>("{\"Console\":\"series-s\"}").NameInMods,"a profile of an older launcher starts with the switch off.");
        }
        /// What the runtime is given: the profile's folder, or no mods at all.
        static void Launch(Install install,Profile profile,string id) {
            Directory.CreateDirectory(install.Shaders); File.WriteAllText(install.Runtime,"inert"); File.WriteAllText(Path.Combine(install.Shaders,"t.dxil"),"inert");
            string game=Path.Combine(install.Root,"game"); Directory.CreateDirectory(game); File.WriteAllText(Path.Combine(game,Install.GameName),"inert"); profile.Game=game;
            Func<string,string> set=key=>{ var env=install.StartInfo(profile).EnvironmentVariables; return env.ContainsKey(key) ? env[key] : null; };
            Require(set("LARP_MOD_PROFILE")==new ModStore(install.Root).Live(id) && set("LARP_NO_MODS")==null,"the profile did not reach the runtime.");
            profile.ModsEnabled=false; Require(set("LARP_MOD_PROFILE")==null && set("LARP_NO_MODS")=="1","the Mods switch did not reach the runtime.");
            profile.ModsEnabled=true; profile.ModProfile="gone"; Require(set("LARP_MOD_PROFILE")==null && set("LARP_NO_MODS")==null,"a deleted profile reached the runtime.");
        }
        /// A tiny 64-bit DLL: one export, and text as a program's own strings lie in it.
        static byte[] Dll(string export,string text) {
            var b=new byte[0x600]; Action<int,uint> put=(at,v)=>BitConverter.GetBytes(v).CopyTo(b,at);
            put(0,0x5A4D); put(0x3C,0x80); put(0x80,0x4550); put(0x84,0x18664); put(0x94,240); put(0x98,0x20B);
            put(0x188+8,0x600); put(0x188+16,0x600);
            if(export!=null) { put(0x108,0x300); put(0x318,1); put(0x320,0x340); put(0x340,0x380); Encoding.ASCII.GetBytes(export).CopyTo(b,0x380); }
            Encoding.ASCII.GetBytes(text).CopyTo(b,0x400); return b;
        }
        const string AsksHook="ViceHook.dll\0scriptRegister\0";
        /// 1.3.63: each mod is put where something loads it, its files follow it, and the player is told what ran.
        static void Loading(string root) {
            var install=new Install(root); var profile=new Profile(); bool playing=false;
            var mods=new ModManager(install,()=>profile,()=>install.Save(profile),()=>playing); var store=mods.Store;
            var empty=new byte[0]; Func<string,byte[]> t=Encoding.ASCII.GetBytes;
            Action<string,string,string,(string Place,byte[] Data)[]> lib=(id,name,version,files)=>{
                string folder=Path.Combine(store.LibraryRoot,id,version);
                foreach(var f in files) { string to=Path.Combine(folder,"files",f.Place.Replace('/','\\')); Directory.CreateDirectory(Path.GetDirectoryName(to)); File.WriteAllBytes(to,f.Data); }
                // As 1.3.62 wrote it: it saw no need of ViceHook in any of these.
                Install.Write(Path.Combine(folder,"mod.json"),new JsonCodec().Serialize(new LibraryMod { Id=id, Name=name, Version=version, Repo="someone/"+id, Files=files.Select(f=>f.Place).ToList(), Needs=new List<string>(), Assets=new List<ModAsset>(), LeftOut=new List<string>() }));
            };
            lib("vise","VISE","v1",new[]{ ("vise_core.dll",t("core")), ("xinput1_4.dll",t("proxy")), ("ViceHook.dll",t("bridge")), ("plugins/vise-luau.asi",t("luau")), ("plugins/vise-menu.asi",t("menu")), ("plugins/.disabled/hello.asi",t("off")), ("scripts/kit.luau",t("--")) });
            lib("kerosene","Kerosene","v1",new[]{ ("mods/ViceHook.dll",t("own")), ("mods/Kerosene.asi",Dll(null,AsksHook)), ("mods/Kerosene/state.ini",t("default")) });
            lib("map","Leonida Map","v1",new[]{ ("mods/LeonidaNativeMap.asi",Dll(null,AsksHook)), ("mods/LeonidaMap/map.ini",t("zoom=1")) });
            lib("multi","Multi","v1",new[]{ ("mods/Multi.asi",Dll("kerosene_addon_init",AsksHook)) });
            lib("gps","GPS","v1",new[]{ ("mods/x3GPS.dll",Dll(null,AsksHook)) });
            Func<string,string[],ModProfile> made=(name,on)=>{ var p=store.Create(name); return store.Change(p.Id,x=>{ foreach(string id in on) x.Mods.Add(new ProfileMod { Id=id, Name=store.Library(id,"v1").Name, Version="v1", Enabled=true }); }); };
            Func<ModProfile,string,string> at=(p,place)=>Path.Combine(store.Live(p.Id),place.Replace('/','\\'));
            Func<ModProfile,string,string> text=(p,place)=>File.Exists(at(p,place)) ? File.ReadAllText(at(p,place)) : null;
            Action<ModProfile,string,string> write=(p,place,what)=>{ Directory.CreateDirectory(Path.GetDirectoryName(at(p,place))); File.WriteAllText(at(p,place),what); };
            Action<ModProfile,string,bool> turn=(p,id,on)=>store.Sync(store.Change(p.Id,x=>x.Find(id).Enabled=on));

            // Mods that ask for ViceHook without importing it, new ones and those installed by 1.3.62.
            string dll=Path.Combine(root,"made.asi"); File.WriteAllBytes(dll,Dll("kerosene_addon_init",AsksHook));
            var layout=ModLayout.Arrange("multi",new[]{"Multi.asi"},_=>PeInfo.Read(dll)); Require(layout.WantsViceHook && layout.Needs.SequenceEqual(new[]{"kerosene"}),"a page of Kerosene's menu is installed without Kerosene.");
            var a=made("Loaders",new[]{"vise","map","gps"}); store.Sync(a);
            Require(File.Exists(at(a,"plugins/LeonidaNativeMap.asi")) && !File.Exists(at(a,"mods/LeonidaNativeMap.asi")),"a map made for ViceHook lies where VISE does not load it, so it never starts.");
            Require(File.Exists(at(a,"mods/x3GPS.dll")),"a mod that starts from mods\\ was taken away from there.");
            Require(store.Make(made("Alone",new[]{"map"})).Missing.Keys.SequenceEqual(new[]{"vise"}),"a mod made for ViceHook does not ask for VISE.");
            Require(store.Make(made("Page",new[]{"multi"})).Missing.Keys.SequenceEqual(new[]{"kerosene"}),"Kerosene Multiplayer alone does not ask for Kerosene, or asks for more.");
            var two=made("Two",new[]{"kerosene","multi"}); Require(store.Make(two).Missing.Count==0,"Kerosene and its page ask for a third mod.");
            Func<ModProfile,string> beside=p=>String.Join("|",store.Make(p).Files.Keys.Where(x=>x.EndsWith(".asi") && (x.Contains("Kerosene") || x.Contains("Multi"))));
            Require(beside(two)=="mods/Kerosene.asi|mods/Multi.asi","without VISE, Kerosene and its page are apart: "+beside(two));
            two=store.Change(two.Id,x=>x.Mods.Add(new ProfileMod { Id="vise", Name="VISE", Version="v1", Enabled=true })); Require(beside(two)=="plugins/Kerosene.asi|plugins/Multi.asi","with VISE, Kerosene and its page are apart: "+beside(two));
            two=store.Change(two.Id,x=>x.ViseCoexist="standalone"); Require(beside(two)=="mods/Kerosene.asi|mods/Multi.asi","on its own ViceHook, Kerosene and its page are apart: "+beside(two));

            // What a player saved goes with the mod, both ways, and an older file never replaces a newer one.
            var b=made("Saves",new[]{"vise","kerosene","map"}); store.Sync(b); profile.ModProfile=b.Id;
            write(b,"plugins/Kerosene/state.ini","mine"); write(b,"plugins/Kerosene/cars/fast.json","garage"); write(b,"plugins/LeonidaMap/progress.json","50 found"); write(b,"plugins/Kerosene_log.txt","log"); write(b,"plugins/other.txt","not Kerosene's");
            store.Sync(store.Change(b.Id,x=>x.ViseCoexist="standalone"));
            Require(text(b,"mods/Kerosene/state.ini")=="mine" && text(b,"mods/Kerosene/cars/fast.json")=="garage" && text(b,"mods/LeonidaMap/progress.json")=="50 found" && text(b,"mods/Kerosene_log.txt")=="log","settings or saves stayed behind when the ViceHook mode changed.");
            Require(!Directory.Exists(at(b,"plugins/Kerosene")) && text(b,"plugins/other.txt")=="not Kerosene's","the old folder is still there, or another mod's file was taken.");
            write(b,"mods/LeonidaMap/progress.json","60 found"); store.Sync(store.Change(b.Id,x=>x.ViseCoexist="bridge"));
            Require(text(b,"plugins/Kerosene/state.ini")=="mine" && text(b,"plugins/LeonidaMap/progress.json")=="60 found","settings or saves did not come back.");
            turn(b,"vise",false); Require(text(b,"mods/Kerosene/state.ini")=="mine" && text(b,"mods/LeonidaMap/progress.json")=="60 found","turning VISE off lost the saves."); turn(b,"vise",true);
            turn(b,"kerosene",false); store.Change(b.Id,x=>x.ViseCoexist="standalone"); turn(b,"kerosene",true);
            Require(text(b,"mods/Kerosene/state.ini")=="mine" && text(b,"mods/Kerosene/cars/fast.json")=="garage","settings that waited while the mod was off were lost by a change of mode.");
            // 1.3.62 left some on both sides.
            foreach(bool newerHere in new[]{ true, false }) {
                write(b,"plugins/LeonidaMap/progress.json","there"); write(b,"mods/LeonidaMap/progress.json","here"); write(b,"plugins/Kerosene/state.ini","state there"); write(b,"mods/Kerosene/state.ini","state here");
                foreach(string file in new[]{"LeonidaMap/progress.json","Kerosene/state.ini"}) File.SetLastWriteTimeUtc(at(b,(newerHere?"plugins/":"mods/")+file),DateTime.UtcNow.AddHours(-3));
                string used=newerHere?"here":"there", other=newerHere?"there":"here", older=Path.Combine(store.ProfileFolder(b.Id),"older");
                var plan=store.Sync(store.Profile(b.Id));
                Require(text(b,"mods/LeonidaMap/progress.json")==used && text(b,"mods/Kerosene/state.ini")=="state "+used,"an older save was used in the place of a newer one.");
                var kept=Directory.GetFiles(older,"*",SearchOption.AllDirectories).Select(File.ReadAllText).ToList();
                Require(kept.Contains(other) && kept.Contains("state "+other) && ModManager.Older(plan).Contains("Kerosene and Leonida Map"),"the older of two saves was thrown away, or nothing was said.");
            }
            store.Sync(store.Profile(b.Id)); Require(text(b,"mods/LeonidaMap/progress.json")=="there","a second start changed the saves again.");

            // What the page says of the two menus and the two modes.
            store.Sync(store.Change(b.Id,x=>x.ViseCoexist="bridge"));
            Func<JsonElement> view=()=>JsonDocument.Parse(JsonSerializer.Serialize(mods.View())).RootElement;
            Func<string> note=()=>view().GetProperty("coexistNote").GetString();
            Require(view().GetProperty("viseHook").GetString()=="Kerosene" && note().Contains("F4 opens one window with two tabs, Kerosene and VISE") && note().Contains("F4 closes it") && !note().Contains("F5") && !note().Contains("LB+RB"),"the page names the wrong keys for the menus: "+note());
            profile.Advanced["LARP_UNIFIED_MOD_MENU"]="off"; Require(!note().Contains("F4"),"the page promises one window that is switched off."); profile.Advanced.Remove("LARP_UNIFIED_MOD_MENU");
            mods.SetViseCoexist("standalone").Wait(); string said=view().GetProperty("say").GetProperty("text").GetString(); Require(said.Contains("its menu stays") && File.Exists(at(b,"plugins/vise-menu.asi")),"the page says VISE's menu is off, and it is not: "+said);

            // A big mod is being placed: the page still answers, and Stop leaves a profile the next start completes.
            var many=Enumerable.Range(0,300).Select(n=>("mods/Big/"+n+".txt",t("x"))).ToArray(); lib("big","Big","v1",many);
            var big=made("Big one",new[]{"big","kerosene","vise"}); profile.ModProfile=big.Id;
            using(var stop=new CancellationTokenSource()) using(var inside=new ManualResetEventSlim()) using(var go=new ManualResetEventSlim()) {
                bool stopped=false;
                var work=System.Threading.Tasks.Task.Run(()=>{ try { store.Sync(store.Profile(big.Id),stop.Token,percent=>{ if(percent>30) { inside.Set(); go.Wait(); } }); } catch(OperationCanceledException) { stopped=true; } });
                Require(inside.Wait(20000),"no progress is told while files are placed.");
                var page=System.Threading.Tasks.Task.Run(()=>{ view(); mods.ActiveHandoff(mods.Active); }); bool answered=page.Wait(5000);
                stop.Cancel(); go.Set(); work.Wait(); page.Wait();
                Require(answered,"the page stands still while a mod's files are placed."); Require(stopped,"Stop did nothing while files were placed.");
            }
            int part=Directory.GetFiles(at(big,"mods/Big")).Length; Require(part>0 && part<300,"it was not stopped part way.");
            store.Sync(store.Profile(big.Id)); Require(Directory.GetFiles(at(big,"mods/Big")).Length==300 && !Directory.Exists(Path.Combine(store.ProfileFolder(big.Id),"stash")),"the start after Stop did not complete the profile, or took its own files for the player's.");

            Ran(mods,profile,made,at,write,lib,on=>playing=on);
        }
        /// After a session: which mods started, by what the loaders wrote. Lines as in real logs, shortened.
        static void Ran(ModManager mods,Profile profile,Func<string,string[],ModProfile> made,Func<ModProfile,string,string> at,Action<ModProfile,string,string> write,Action<string,string,string,(string Place,byte[] Data)[]> lib,Action<bool> playing) {
            var store=mods.Store; Func<string,byte[]> t=Encoding.ASCII.GetBytes;
            lib("hello","Hello","v1",new[]{ ("scripts/hello.luau",t("print()")) });
            lib("radio","Radio","v1",new[]{ ("plugins/radio.asi",t("radio")), ("scripts/.disabled/old.luau",t("--")) });
            var p=made("Ran",new[]{"vise","map","radio","hello"}); profile.ModProfile=p.Id; store.Sync(p);
            Func<JsonElement> view=()=>JsonDocument.Parse(JsonSerializer.Serialize(mods.View())).RootElement;
            Func<string,string> row=id=>{ var h=view().GetProperty("installed").EnumerateArray().Single(x=>x.GetProperty("id").GetString()==id).GetProperty("health"); return h.ValueKind==JsonValueKind.Null ? "" : h.GetProperty("state").GetString()+" "+h.GetProperty("why").GetString(); };
            const string summary="[INFO] plugin directory load complete: loaded=3, failed=0, plain=0\n", luau="[INFO] loaded plugin 'vise-luau.asi'\n[INFO] loaded plugin 'vise-menu.asi'\n", watch="[INFO] luau directory watch active: 'scripts'\n";
            Action<string,string> session=(vise,report)=>{ store.Began(store.Profile(p.Id)); foreach(string log in new[]{"vise.log","load-report.json"}) File.Delete(at(p,log)); if(report!=null) write(p,"load-report.json",report); if(vise!=null) write(p,"vise.log",vise); };
            // Yesterday's log says nothing of today's start, and nor does one of a game that still runs.
            write(p,"vise.log",luau+"[INFO] loaded plugin 'radio.asi'\n"+summary); File.SetLastWriteTimeUtc(at(p,"vise.log"),DateTime.UtcNow.AddDays(-1)); store.Began(store.Profile(p.Id));
            Require(row("radio")=="" && row("map")=="","an old log was taken for the last start.");
            session(luau+"[INFO] loaded plugin 'radio.asi'\n[ERROR] plugin 'LeonidaNativeMap.asi' initialization failed (vise_plugin_init returned 3)\n"+watch+summary,"{\"done\":true,\"files\":[{\"file\":\"xinput1_4.dll\",\"state\":\"loaded\"}]}");
            playing(true); Require(row("radio")=="","a running game's log was judged."); playing(false);
            Require(row("radio")=="started " && row("vise")=="started " && row("hello")=="started ","mods that started are not shown as started: "+row("radio")+"/"+row("vise")+"/"+row("hello"));
            Require(row("map").StartsWith("failed ") && row("map").Contains("initialization failed (vise_plugin_init returned 3)"),"a mod that did not start is not shown with the log's reason: "+row("map"));
            Require(view().GetProperty("scriptsOff").ValueKind==JsonValueKind.Null,"scripts ran, and the page says they did not.");
            session("[INFO] loaded config from 'vise.ini': enable_luau_watch=false\n"+luau+"[INFO] loaded plugin 'radio.asi'\n[WARN] [radio] 25 of 26 hooks installed, some features are off; see above\n"+summary,null);
            Require(view().GetProperty("scriptsOff").GetString().StartsWith("VISE started no scripts last time, so Hello did not run") && row("hello").StartsWith("failed "),"script mods did nothing, and the page does not say so.");
            Require(row("radio").StartsWith("partly ") && row("radio").Contains("25 of 26 hooks") && row("map").Contains("did not load LeonidaNativeMap.asi"),"a mod that half works, or was never loaded: "+row("radio")+"/"+row("map"));
            session(luau+"[INFO] loaded plugin 'radio.asi'\n[INFO] loaded plugin 'LeonidaNativeMap.asi'\n"+watch+"[ERROR] Luau syntax error in 'hello.luau': line 3\n"+summary,null);
            Require(row("hello").StartsWith("failed ") && row("hello").Contains("line 3") && row("map")=="started ","a script with a fault: "+row("hello"));
            // A virus scanner's work is named in words, and what depended on the file is told too.
            foreach(int code in new[]{225,226}) {
                session(null,"{\"done\":true,\"files\":[{\"file\":\"xinput1_4.dll\",\"state\":\"failed\",\"error\":"+code+"}]}");
                string problem=view().GetProperty("installed").EnumerateArray().Single(x=>x.GetProperty("id").GetString()=="vise").GetProperty("problem").GetString();
                Require(problem.Contains("your virus protection blocked it") && problem.Contains("every mod that needs it did not run") && !problem.Contains("Windows error"),"a file blocked by virus protection: "+problem);
                Require(row("radio").StartsWith("failed ") && row("radio").Contains("needs VISE"),"a mod that needs VISE is not told of: "+row("radio"));
            }
            // An update has not been started yet.
            session(luau+"[INFO] loaded plugin 'radio.asi'\n"+summary,null); Require(row("radio")=="started ","the last start"); lib("radio","Radio","v2",new[]{ ("plugins/radio.asi",t("two")) });
            store.Change(p.Id,x=>x.Find("radio").Version="v2"); Require(row("radio")=="","an update is said to have started before it ever did.");
            // Kerosene's own ViceHook writes its own list.
            var k=made("Hooked",new[]{"kerosene","map"}); profile.ModProfile=k.Id; store.Sync(k); store.Began(k);
            write(k,"mods/ViceHook.log","[10:00:00.100] load report, plugins: 1 loaded, 1 refused, 0 skipped\n[10:00:00.100]   Loaded  Kerosene.asi\n[10:00:00.100]   Refused  LeonidaNativeMap.asi: it needs a newer ViceHook.\n[10:00:09.000] plugin Kerosene.asi takes 15.0 ms a frame (over 5 ms): the game may stutter (console: perf)\n");
            Require(row("kerosene").StartsWith("partly ") && row("kerosene").Contains("15.0 ms") && row("map")=="failed ViceHook did not load LeonidaNativeMap.asi: it needs a newer ViceHook.","ViceHook's list: "+row("kerosene")+"/"+row("map"));
        }
        /// An install that can start, but for its inert game; and a way to put mods into its library and profile.
        static (Install Install,Profile Profile,ModStore Store,ModProfile Mods,Action<string,string,string,string,(string Place,string Text)[]> Add) Ready(string root) {
            var install=new Install(root); var store=new ModStore(install.Root); var made=store.Create("Friday");
            string game=Path.Combine(install.Root,"game"); Directory.CreateDirectory(game); File.WriteAllText(Path.Combine(game,Install.GameName),"inert");
            Directory.CreateDirectory(install.Shaders); File.WriteAllText(Path.Combine(install.Shaders,"t.dxil"),"inert"); File.WriteAllText(install.Runtime,"inert");
            return (install,new Profile { Game=game, ModsEnabled=true, ModProfile=made.Id },store,made,(id,name,mode,program,files)=>{
                string folder=Path.Combine(store.LibraryRoot,id,"v1");
                foreach(var x in files) { string to=Path.Combine(folder,"files",x.Place.Replace('/','\\')); Directory.CreateDirectory(Path.GetDirectoryName(to)); File.WriteAllText(to,x.Text); }
                bool setup=mode=="setup";
                Install.Write(Path.Combine(folder,"mod.json"),new JsonCodec().Serialize(new LibraryMod { Id=id, Name=name, Version="v1", Repo="someone/"+id, InstallKind=setup ? ModInstallKind.Installer : mode!=null ? ModInstallKind.Companion : ModInstallKind.Mods,
                    ToolExe=setup ? null : program, InstallerFile=setup ? program : null, CompanionMode=setup ? null : mode, Files=files.Select(x=>x.Place).ToList(), Needs=new List<string>(), Assets=new List<ModAsset>(), LeftOut=new List<string>() }));
                store.Change(made.Id,x=>x.Mods.Add(new ProfileMod { Id=id, Name=name, Version="v1", Enabled=true }));
            });
        }
        /// While this is held Windows starts the program no more than one that virus protection blocks, and shows no box.
        static FileStream Blocked(string program) { return new FileStream(program,FileMode.Open,FileAccess.Read,FileShare.None); }
        /// Companion apps, names in settings files, and Play without a window (1.3.63).
        static void Programs(string root) {
            var (install,profile,store,made,add)=Ready(root); string live=store.Live(made.Id); Func<string,string> at=x=>Path.Combine(live,x.Replace('/','\\'));
            Func<ModProfile> now=()=>store.Profile(made.Id);
            foreach(var x in new[]{ ("6mp-smp-launcher","6MP","handoff"), ("vi-mp","VI:MP","handoff"), ("tracker","Tracker","manual"), ("larp-coop","larp-coop","manual") })
                add(x.Item1,x.Item2,x.Item3,"tools/"+x.Item1+"/app.exe",new[]{ ("tools/"+x.Item1+"/app.exe","not a program") });
            add("setup","Setup","setup","tools/setup/installer/Setup.exe",new[]{ ("tools/setup/installer/Setup.exe","not a program") });
            add("radio","Radio",null,null,new[]{ ("mods/Radio.asi","asi") }); store.Sync(now());

            // A program that joins checked servers never gets the profile's mods, whenever it is started.
            Func<string,string,string,string> given=(id,mode,key)=>{
                store.Change(made.Id,x=>{ x.Find(id).CompanionMode=mode; x.Find(id).CompanionChosen=true; });
                var env=Launcher.CompanionStart(install,profile,now(),store,store.Make(now()).Companions.Single(x=>x.Id==id)).EnvironmentVariables; return env.ContainsKey(key) ? env[key] : null;
            };
            foreach(string mode in new[]{ "handoff","before","manual" }) {
                foreach(string id in new[]{ "6mp-smp-launcher","vi-mp" }) Require(given(id,mode,"LARP_MOD_PROFILE")==null && given(id,mode,"LARP_MODS_DIR")==null,id+" gets the single-player mods when it is started as "+mode+".");
                // A co-op launcher keeps them, and its own mod in bin\mods loads too.
                Require(given("larp-coop",mode,"LARP_MOD_PROFILE")==live && given("larp-coop",mode,"LARP_MODS_DIR")==Path.Combine(install.Bin,"mods"),"a co-op launcher loses the profile's mods or its own, as "+mode+".");
            }
            Require(given("tracker","manual","LARP_MOD_PROFILE")==live && given("tracker","manual","LARP_MODS_DIR")==null,"an app that helps the game does not find the profile.");

            // Off: no Launch, no Run installer, and the reason where one is pressed all the same.
            var mods=new ModManager(install,()=>profile,()=>{ },()=>false); Func<JsonElement> view=()=>JsonSerializer.SerializeToElement(mods.View());
            Func<string,JsonElement> row=id=>view().GetProperty("installed").EnumerateArray().Single(x=>x.GetProperty("id").GetString()==id);
            Func<string,string> refused=id=>{ try { mods.ResolveTool(id,id=="setup"); return ""; } catch(Exception e) when(ModCatalog.Ordinary(e) || e is InvalidOperationException) { return e.Message; } };
            mods.Open("tracker"); Require(row("tracker").GetProperty("toolReady").GetBoolean() && view().GetProperty("detail").GetProperty("tool").ValueKind==JsonValueKind.Object && row("setup").GetProperty("installer").ValueKind==JsonValueKind.Object,"an app that is on cannot be launched.");
            store.Change(made.Id,x=>{ x.Find("tracker").Enabled=false; x.Find("setup").Enabled=false; }); store.Sync(now());
            Require(!row("tracker").GetProperty("toolReady").GetBoolean() && view().GetProperty("detail").GetProperty("tool").ValueKind==JsonValueKind.Null && row("setup").GetProperty("installer").ValueKind==JsonValueKind.Null,"a mod that is off still offers Launch or Run installer.");
            mods.Open("setup"); Require(view().GetProperty("detail").GetProperty("installer").ValueKind==JsonValueKind.Null,"the page of an installer that is off offers to run it."); mods.Close();
            Require(row("tracker").GetProperty("kindBadge").GetString()==ModInstallKind.BadgeOf(ModInstallKind.Companion) && refused("tracker")=="Turn Tracker on first." && refused("setup")=="Turn Setup on first.","an app that is off: "+refused("tracker")+"/"+refused("setup"));
            store.Change(made.Id,x=>x.Find("tracker").Enabled=true); store.Sync(now());

            // While the game runs, opening an app leaves the files under the game alone.
            var programs=SaveSearch.ProcessNames;
            using(var host=new Launcher(install,profile,"Test",true)) try {
                string app=Path.Combine(store.ProfileFolder(made.Id),"tools","tracker","app.exe");
                Func<string> open=()=>{ using(File.Exists(app) ? Blocked(app) : null) try { host.LaunchModTool("tracker",false); return ""; } catch(Exception e) when(e is System.ComponentModel.Win32Exception || e is InvalidOperationException || e is IOException) { return e is System.ComponentModel.Win32Exception ? "started" : e.Message; } };
                store.Change(made.Id,x=>x.Find("radio").Enabled=false);
                SaveSearch.ProcessNames=()=>new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "larp" };
                Require(open()=="started" && File.Exists(at("mods/Radio.asi")),"opening an app took a mod's file from under the running game.");
                File.Delete(app); string said=open();
                Require(said.StartsWith("Close the game first.") && File.Exists(at("mods/Radio.asi")) && !File.Exists(app),"an app that is not placed yet, while the game runs: "+said);
                SaveSearch.ProcessNames=programs; store.Sync(now()); store.Change(made.Id,x=>x.Find("radio").Enabled=true); store.Sync(now()); store.Change(made.Id,x=>x.Find("radio").Enabled=false);
                Require(open()=="started" && !File.Exists(at("mods/Radio.asi")),"with the game closed, an app does not get the profile as it is now.");
            } finally { SaveSearch.ProcessNames=programs; }

            // The player's name goes to multiplayer mods only, and only where a player's name stands.
            string sign="username=mylogin\r\n", cars="{ \"cars\": [ { \"displayName\": \"Cheetah\" } ], \"vehicle\": { \"displayName\": \"Comet\" }, /* you */ \"player\": { \"displayName\": \"Gu\\u00e9st\" } }";
            add("web-radio","Web Radio",null,null,new[]{ ("mods/WebRadio.asi","asi"), ("mods/WebRadio/account.ini",sign), ("mods/WebRadio/x.json","{\"displayName\":\"Station\"}") });
            add("garage-mp","Garage MP",null,null,new[]{ ("mods/Garage.asi","asi"), ("mods/Garage/garage.json",cars) });
            add("list-mp","List MP",null,null,new[]{ ("mods/List.asi","asi"), ("mods/List/cars.json","{ \"cars\": [ { \"displayName\": \"Cheetah\" } ] }") });
            Func<string,string> toml=line=>"# Bob's\r\n[player]\r\n"+line+"\r\n";
            var written=new[]{ ("player_name = 'Bob' # me","player_name = 'Lucia' # me"), ("player_name = \"Bob\"","player_name = \"Lucia\""), ("player_name = ''","player_name = 'Lucia'"),
                ("player_name = Bob","player_name = Bob"), ("player_name = \"B\\\"ob\"","player_name = \"B\\\"ob\""), ("player_name = \"\"\"Bob\"\"\"","player_name = \"\"\"Bob\"\"\"") };
            for(int i=0;i<written.Length;i++) add("toml"+i+"-mp","Toml "+i,null,null,new[]{ ("mods/Toml"+i+".asi","asi"), ("mods/Toml"+i+"/config.toml",toml(written[i].Item1)) });
            store.Sync(now()); store.WriteNames(now(),"Lucia");
            Require(File.ReadAllText(at("mods/WebRadio/account.ini"))==sign && File.ReadAllText(at("mods/WebRadio/x.json")).Contains("Station"),"a mod that is not multiplayer lost its sign-in or a name of its own.");
            Require(File.ReadAllText(at("mods/Garage/garage.json"))==cars.Replace("Gu\\u00e9st","Lucia") && File.ReadAllText(at("mods/List/cars.json")).Contains("Cheetah"),"a car was named after the player: "+File.ReadAllText(at("mods/Garage/garage.json")));
            for(int i=0;i<written.Length;i++) Require(File.ReadAllText(at("mods/Toml"+i+"/config.toml"))==toml(written[i].Item2),"a TOML file after the name was written: "+File.ReadAllText(at("mods/Toml"+i+"/config.toml")));
            Require(ModIni.Get("name = 'tis me\n",null,"name")=="'tis me","an ini value that starts with an apostrophe lost its meaning.");
            // What stood there before the first write is kept, once, however often the name changes.
            store.WriteNames(now(),"Raul"); store.WriteNames(now(),"Jason"); var kept=store.ConfigBackups(made.Id,"mods/Garage/garage.json");
            Require(kept.Count==1 && File.ReadAllText(kept[0])==cars,"the file as it was before the player's name is not kept, or kept "+kept.Count+" times.");

            // Play from VISE Manager: what stops it is told in the window, and no new saves folder is made.
            store.Change(made.Id,x=>x.Mods.RemoveAll(m=>m.Id!="radio")); string gone=Path.Combine(root,"drive","other build","data"), why;
            string own=profile.Data; profile.Data=gone; profile.DataBeforeUse=own;
            Require(!Program.QuickPlay(install,profile,true,out why) && why.Contains(gone) && why.Contains("not there") && !Directory.Exists(gone),"Play from VISE Manager starts anew when the saves folder is gone: "+why);
            profile.DataBeforeUse=null; profile.Data=own;
            using(Blocked(install.Runtime)) Require(!Program.QuickPlay(install,profile,true,out why) && why.StartsWith("The game could not be started. ") && why.Contains("larp.exe"),"a game that Windows does not start is not told of: "+why);
            add("helper","Helper","before","tools/helper/app.exe",new[]{ ("tools/helper/app.exe","not a program") }); store.Change(made.Id,x=>{ x.Find("helper").CompanionMode="before"; x.Find("helper").CompanionChosen=true; }); store.Sync(now());
            using(Blocked(Path.Combine(store.ProfileFolder(made.Id),"tools","helper","app.exe"))) Require(!Program.QuickPlay(install,profile,true,out why) && why.StartsWith("The game could not be started. ") && why.Contains("app.exe"),"an app that Windows does not start is not told of: "+why);
            Require(!Program.ErrorToFile(new[]{ "--play","--direct" }) && !Program.ErrorToFile(new[]{ "--play" }) && Program.ErrorToFile(new[]{ "--self-test","report.txt" }),"an error of Play from VISE Manager goes into a file nobody reads.");
        }
        /// VISE Manager: its settings are its own, and PLAY.cmd works from any folder (1.3.63).
        static void Manager(string root) {
            var (install,profile,store,made,add)=Ready(Path.Combine(root,"Jos\u00e9 \u0416 100%OS%")); string live=Path.GetFullPath(store.Live(made.Id)), file=Path.Combine(root,"VISE","manager-settings.json");
            add("vise","VISE",null,null,new[]{ ("vise_core.dll","core"), ("xinput1_4.dll","proxy") }); store.Sync(store.Profile(made.Id)); File.WriteAllText(Path.Combine(install.Root,"Liveleek.exe"),"inert");
            ViseBridge.Sync(install,profile,store,file); Require(!File.Exists(file) && !Directory.Exists(Path.GetDirectoryName(file)),"someone without VISE Manager got a settings file for it.");
            foreach(string folder in new[]{ install.Bin,live }) {
                string play=File.ReadAllText(Path.Combine(folder,"PLAY.cmd")); var paths=System.Text.RegularExpressions.Regex.Matches(play,"\"(%~dp0[^\"]*)\"").Select(x=>x.Groups[1].Value.Replace("%~dp0",folder+"\\")).ToList();
                Require(play.All(c=>c<128) && !play.Replace("%~dp0","").Contains('%') && paths.Count==2 && Path.GetFullPath(paths[0])==Path.GetFullPath(install.Root) && File.Exists(paths[1]) && paths[1].EndsWith("\\Liveleek.exe"),"PLAY.cmd does not find Liveleek in a folder with accents or a % sign: "+play);
            }
            Directory.CreateDirectory(Path.GetDirectoryName(file));
            foreach(string text in new[]{ "{ \"theme\": \"mine\", ","[1]","{\"custom_runners\":{\"later\":1}}","{\"theme\":\"a\",\"theme\":\"b\"}" }) {
                File.WriteAllText(file,text); ViseBridge.Sync(install,profile,store,file); Require(File.ReadAllText(file)==text,"VISE Manager's settings were replaced: "+text);
            }
            // Entries of a later VISE Manager stay, and Liveleek's own is brought up to date where it stands.
            File.WriteAllText(file,"{\"last_runner\":{\"path\":\"x\"},\"custom_runners\":[{\"path\":\"y\"},\"C:\\\\OtherRunner\","+JsonSerializer.Serialize(install.Bin)+",7,"+JsonSerializer.Serialize(live)+"],\"theme\":\"mine\"}");
            ViseBridge.Sync(install,profile,store,file); var read=JsonDocument.Parse(File.ReadAllText(file)).RootElement; var list=read.GetProperty("custom_runners");
            Require(read.GetProperty("last_runner").GetProperty("path").GetString()=="x" && read.GetProperty("theme").GetString()=="mine" && list.GetArrayLength()==4 && list[0].GetProperty("path").GetString()=="y" && list[1].GetString()=="C:\\OtherRunner" && list[2].GetString()==live && list[3].GetInt32()==7,"VISE Manager's list after a start: "+read);
            File.WriteAllText(file,"{}"); ViseBridge.Sync(install,profile,store,file); read=JsonDocument.Parse(File.ReadAllText(file)).RootElement;
            Require(read.GetProperty("custom_runners")[0].GetString()==live && read.GetProperty("last_runner").GetString()==live,"VISE Manager does not get Liveleek at its first look.");
        }
        /// Every button and choice of the Mods page, sent the way the page's own code sends it, reaches
        /// its action. In 1.3.62 the install type took the place of the message's kind, and nothing installed.
        static void Buttons(string root,Dictionary<string,byte[]> served) {
            var install=new Install(root); string catalog=Path.Combine(root,"mods","catalog"); byte[] app=Encoding.ASCII.GetBytes("not a program"); lock(served) served["App.exe"]=app;
            Install.Write(Path.Combine(catalog,"mods.json"),"{\"mods\":[{\"id\":\"kit\",\"name\":\"Kit\",\"repo\":\"someone/kit\",\"category\":\"fun\",\"body\":\"A kit.\",\"gh\":{\"release\":{\"tag\":\"v1\"}}}]}");
            Install.Write(Path.Combine(catalog,"releases",CacheName("github|someone/kit")+".json"),"[{\"tag_name\":\"v1\",\"assets\":[{\"name\":\"App.exe\",\"size\":"+app.Length+",\"browser_download_url\":\"https://github.com/x/App.exe\"}]}]");
            string page=WebHost.Markup(); Func<string,string> one=pattern=>{ var m=System.Text.RegularExpressions.Regex.Match(page,pattern); Require(m.Success,"the page's code is not as this test reads it: "+pattern); return m.Groups[1].Value; };
            Func<string,HashSet<string>> all=pattern=>System.Text.RegularExpressions.Regex.Matches(page,pattern).Select(m=>m.Groups[1].Value).ToHashSet();
            // { a, ...args, b } as the page's language builds it: what stands later wins.
            string pushed=one(@"queue\.push\(\{([^}]*)\}\)"), wrapped=one(@"const mods=\(action,args=\{\}\)=>request\('mods',\{([^}]*)\}\)");
            Func<string,string,string,Dictionary<string,object>,Dictionary<string,object>> build=(shape,name,value,args)=>{
                var made=new Dictionary<string,object>();
                foreach(string part in shape.Split(',').Select(x=>x.Trim())) if(part=="...args") foreach(var x in args) made[x.Key]=x.Value; else { Require(part==name,"the page sends "+part); made[name]=value; }
                return made;
            };
            var opened=new List<string>(); var open=Launcher.CrashOpen; Launcher.CrashOpen=opened.Add; var choose=Launcher.ModsFile; Launcher.ModsFile=(owner,name)=>null;
            using(var host=new Launcher(install,new Profile(),"Test",true)) try {
                Func<object,JsonElement> dispatch=x=>JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(x)));
                Func<string,(string,object)[],JsonElement> send=(action,args)=>dispatch(build(pushed,"kind","mods",build(wrapped,"action",action,args.ToDictionary(x=>x.Item1,x=>x.Item2))));
                Func<JsonElement> settled=()=>{ for(int i=0;i<400;i++) { var m=dispatch(new { kind="poll" }).GetProperty("mods"); if(!host.Mods.Busy && m.GetProperty("job").ValueKind==JsonValueKind.Null && !m.GetProperty("refreshing").GetBoolean() && (m.GetProperty("detail").ValueKind==JsonValueKind.Null || !m.GetProperty("detail").GetProperty("loading").GetBoolean())) return m; Thread.Sleep(25); } throw new Exception("Mods: the page's job does not end."); };
                Func<string,bool> known=action=>{
                    bool found=true; try { send(action,new (string,object)[]{ ("id","no-such-mod"), ("name","Buttons"), ("value",true), ("text","x"), ("limit",24) }); } catch(Exception e) { found=e.Message!="Unknown launcher message."; }
                    settled(); return found;
                };
                dispatch(new { kind="navigate", page="Mods" }); settled();
                // The kit's page: choose a type, install, then the choices of an installed app.
                string typeOf=one(@"t\.id==='m-install-kind'\)mods\('install-kind',\{id:t\.dataset\.id,(\w+):t\.value\}"), typeBy=one(@"b\.dataset\.kind\?\{(\w+):b\.dataset\.kind\}"), modeOf=one(@"t\.id==='m-comp-mode'\)mods\('companion-mode',\{id:t\.dataset\.id,(\w+):t\.value\}");
                send("open",new (string,object)[]{ ("id","kit") }); settled();
                // Only the button says the type here: nothing is chosen under Install as yet, and Auto takes the file for an app.
                send("install",new (string,object)[]{ ("id","kit"), (typeBy,"installer") });
                Require(settled().GetProperty("installed").EnumerateArray().Any(x=>x.GetProperty("installKind").GetString()=="installer"),"the type an Install button carries does not reach the launcher.");
                Require(send("install-kind",new (string,object)[]{ ("id","kit"), (typeOf,"companion") }).GetProperty("mods").GetProperty("detail").GetProperty("selectedKind").GetString()=="companion","the choice under Install as does nothing.");
                send("install",new (string,object)[]{ ("id","kit"), (typeBy,"companion") }); var row=settled().GetProperty("installed").EnumerateArray().SingleOrDefault();
                Require(row.ValueKind==JsonValueKind.Object && row.GetProperty("installKind").GetString()=="companion" && row.GetProperty("toolReady").GetBoolean(),"Install on a mod's page does not install it as chosen.");
                Require(send("companion-mode",new (string,object)[]{ ("id","kit"), (modeOf,"before") }).GetProperty("mods").GetProperty("installed")[0].GetProperty("companionMode").GetString()=="before","the choice under Companion launch does nothing.");
                // Whatever a message carries, it stays a message of the Mods page.
                foreach(string field in new[]{ "auto","companion" }) Require(build(pushed,"kind","mods",new Dictionary<string,object> { ["kind"]=field })["kind"] as string=="mods","a button's own field turns its message into another one.");
                // And all the others: those the page sends by name, and those it sends as the button is called.
                var sent=all(@"\bmods\('([\w-]+)'"); var handled=all(@"\bm==='([\w-]+)'"); var buttons=all("data-m=\"([\\w-]+)\"");
                foreach(string first in all(@"\bmbtn\(([^,]+),")) foreach(System.Text.RegularExpressions.Match m in System.Text.RegularExpressions.Regex.Matches(first,@"(?<!=)'([\w-]+)'")) buttons.Add(m.Groups[1].Value);
                Require(sent.Count>=12 && buttons.Count>30 && buttons.Contains("profile-rename") && buttons.Contains("launch-tool"),"the page's buttons are not found: "+sent.Count+"/"+buttons.Count);
                foreach(string action in sent.OrderBy(x=>x)) Require(known(action),"the launcher does not know what the page sends: "+action);
                foreach(string action in buttons.OrderBy(x=>x)) Require(known(action) || handled.Contains(action),"a button of the Mods page does nothing: "+action);
                Require(!known("no-such-action"),"an unknown message is taken for a known one.");
                var choices=System.Text.RegularExpressions.Regex.Matches(page,"<(?:select|input type=\"checkbox\")[^>]*?\\bid=\"((?:m|cfg|mods)-[\\w-]+)[^>]*").ToList(); Require(choices.Count>9,"the page's choices are not found: "+choices.Count);
                Require(page.Contains("dataset.mtoggle&&!t.checked&&askOff(") && page.Contains("'disable-handoff'){if(!askOff("),"a mod that others need is turned off without a word.");
                foreach(var choice in choices) { string id=choice.Groups[1].Value; Require(page.Contains(".id==='"+id+"'") || page.Contains(".id!=='"+id+"'") || choice.Value.Contains("data-mtoggle") && page.Contains("t.dataset.mtoggle)mods('toggle'") || choice.Value.Contains("data-mswitch") && page.Contains("'mswitch' in t.dataset)mods('switch'"),"a choice of the Mods page does nothing: "+id); }
                Require(opened.Contains(ModCatalog.Page) && opened.Any(x=>x.StartsWith(root,StringComparison.OrdinalIgnoreCase)),"the page's links open nothing.");
            } finally { Launcher.CrashOpen=open; Launcher.ModsFile=choose; }
        }
        /// Needs an author only writes about, the warnings, and share codes with more than versions (1.3.63).
        static void Needing(string root,Dictionary<string,byte[]> served) {
            var install=new Install(root); var profile=new Profile(); string catalog=Path.Combine(root,"mods","catalog"); bool playing=false;
            var entries=new Dictionary<string,string>(); ModManager mods=null;
            Action again=()=>mods=new ModManager(install,()=>profile,()=>install.Save(profile),()=>playing);
            // A mod of the list; its files are plain ones, so that only its page can say what it needs.
            Action<string,string,string,string,string,(string Name,byte[] Data)[]> offer=(id,name,tag,text,more,assets)=>{
                foreach(var a in assets) lock(served) served[a.Name]=a.Data;
                entries[id]="{\"id\":\""+id+"\",\"name\":\""+name+"\",\"repo\":\"someone/"+id+"\",\"category\":\"fun\",\"listedAt\":\"2026-12-25\",\"body\":"+JsonSerializer.Serialize(text)+more+",\"gh\":{\"release\":{\"tag\":\""+tag+"\"}}}";
                Install.Write(Path.Combine(catalog,"releases",CacheName("github|someone/"+id)+".json"),"[{\"tag_name\":\""+tag+"\",\"assets\":["+String.Join(",",assets.Select(a=>"{\"name\":\""+a.Name+"\",\"size\":"+a.Data.Length+",\"digest\":\"sha256:"+Sha(a.Data)+"\",\"browser_download_url\":\"https://github.com/x/"+a.Name+"\"}"))+"]}]");
            };
            Action list=()=>{ Install.Write(Path.Combine(catalog,"mods.json"),"{\"mods\":["+String.Join(",",entries.Values)+"]}"); again(); };
            Action<string,string,string> plain=(id,name,text)=>offer(id,name,"v1",text,"",new[]{ (id+".zip",Zip(("mods/"+id+".asi",id))) });
            Action<string> vise=tag=>offer("vise","VISE",tag,"Runs plugins.","",new[]{ ("VISE-"+tag+".zip",Zip(("VISE/vise_core.dll","core"+tag),("VISE/ViceHook.dll","bridge"),("VISE/vise.ini","[vise]\n"))) });
            vise("v0.9.9"); offer("kerosene","Kerosene","v1","A trainer.","",new[]{ ("kero.zip",Zip(("mods/Kerosene.asi","k"),("mods/ViceHook.dll","hook"))) });
            plain("bikes","Twelve Bikes","Wheelies.\n\nNeeds VISE."); plain("speedo","Better Speedometer","A dial. It needs Kerosene.");
            plain("free-a","Free A","A mod. no VISE required"); plain("free-b","Free B","It requires no VISE.");
            plain("riptide","Riptide","A trainer. Don't run it together with Kerosene."); plain("either","Either Way","## Requirements\n- VISE or ViceHook");
            plain("hook","Hook User","Requires ViceHook."); plain("chain","Chain","Requires Twelve Bikes."); plain("news","Newer","Requires VISE 0.9.9 or newer.");
            plain("both","Both","Requires ViceHook and Kerosene."); offer("both-asi","Both Asi","v1","Requires ViceHook and Kerosene.","",new[]{ ("both-asi.zip",Raw("mods/both.asi",Dll(null,AsksHook))) }); plain("lost-need","Lost Need","Requires Broken Kit."); offer("kit","Broken Kit","v1","A kit.","",new[]{ ("kit-source.zip",Zip(("a.c","x"))) });
            offer("poor","Poor","v1","A mod.",",\"works\":[{\"build\":\"cnf\",\"name\":\"LarpCity\",\"yes\":1,\"n\":4},{\"build\":\"vodka\",\"name\":\"Vodka\",\"yes\":5,\"n\":5}]",new[]{ ("poor.zip",Zip(("mods/poor.asi","p"))) });
            offer("half","Half","v1","A mod.",",\"works\":[{\"build\":\"vodka\",\"name\":\"Vodka\",\"yes\":0,\"n\":5}]",new[]{ ("half.zip",Zip(("mods/half.asi","p"))) });
            offer("app","The App","v1","A standalone launcher. Requires VISE.","",new[]{ ("TheApp.exe",Encoding.ASCII.GetBytes("MZ inert")) });
            list();

            Func<JsonElement> view=()=>JsonSerializer.SerializeToElement(mods.View());
            Func<string> said=()=>view().GetProperty("say").GetProperty("text").GetString();
            Func<bool> failed=()=>view().GetProperty("say").GetProperty("failed").GetBoolean();
            Action<System.Threading.Tasks.Task> done=task=>{ task.Wait(); var say=view().GetProperty("say"); Require(say.ValueKind==JsonValueKind.Null || !failed(),said()); };
            Func<string,JsonElement> page=id=>{ mods.Open(id); for(int i=0;i<200 && view().GetProperty("detail").GetProperty("loading").GetBoolean();i++) Thread.Sleep(20); return view().GetProperty("detail"); };
            Func<JsonElement,string,string> names=(e,key)=>String.Join("|",e.GetProperty(key).EnumerateArray().Select(x=>x.GetProperty("name").GetString()+(x.TryGetProperty("state",out var s) ? " "+s.GetString() : "")));
            Func<JsonElement,string> warned=e=>String.Join("|",e.GetProperty("warnings").EnumerateArray().Select(x=>x.ValueKind==JsonValueKind.String ? x.GetString() : x.GetProperty("text").GetString()));
            Func<string,JsonElement> row=id=>view().GetProperty("installed").EnumerateArray().Single(x=>x.GetProperty("id").GetString()==id);
            Func<string> asks=()=>String.Join("|",view().GetProperty("asks").EnumerateArray().Select(x=>x.GetProperty("byName").GetString()+">"+x.GetProperty("need").GetProperty("name").GetString()));
            Func<string,string> on=id=>{ var m=mods.Active.Find(id); return m==null ? "gone" : (m.Enabled?"on":"off")+(m.Auto?" auto":""); };
            Action<string> fresh=name=>{ profile.ModProfile=mods.Store.Create(name).Id; };

            // The author's words, as they stand on real pages.
            foreach(var x in new[]{ ("bikes","need vise"), ("speedo","need kerosene"), ("free-a",""), ("free-b",""), ("riptide","conflict kerosene"), ("either","maybe vise,maybe vicehook"), ("news","need vise 0.9.9") }) {
                string read=String.Join(",",mods.Catalog.Said(x.Item1).Select(s=>s.Kind+" "+s.Id+(s.Least==null?"":" "+s.Least))); Require(read==x.Item2,"the page of "+x.Item1+" is read as: "+read);
            }
            // Before: the page says what comes with it, and why. After: it is there, and goes with the mod.
            fresh("One"); var d=page("bikes"); Require(names(d,"also")=="VISE" && names(d,"needs")=="VISE missing" && d.GetProperty("needs")[0].GetProperty("words").GetString()=="Needs VISE.","the page does not say what an install brings along: "+names(d,"also")+"/"+names(d,"needs"));
            done(mods.Install("bikes",null)); Require(on("vise")=="on auto" && said().Contains("VISE was installed too, because Twelve Bikes needs it.") && File.Exists(Path.Combine(mods.Store.Live(profile.ModProfile),"vise_core.dll")),"what a mod's page asks for did not come with it: "+said());
            Require(names(page("bikes"),"needs")=="VISE on" && row("vise").GetProperty("neededBy")[0].GetString()=="Twelve Bikes","turning VISE off would not say who needs it.");
            done(mods.Install("free-a",null)); done(mods.Install("free-b",null)); done(mods.Remove("bikes")); Require(on("vise")=="gone" && said().Contains("VISE went with it"),"VISE stays for mods that need none: "+said());
            // What the other mod needs comes too.
            fresh("Chain"); Require(names(page("chain"),"also")=="Twelve Bikes|VISE","the page names not all that comes along: "+names(page("chain"),"also"));
            done(mods.Install("chain",null)); Require(on("bikes")=="on auto" && on("vise")=="on auto","a need of a need is missing."); done(mods.Remove("chain")); Require(mods.Active.Mods.Count==0,"what only came for others stays.");
            // ViceHook: any mod that has it will do, else VISE.
            fresh("Hook"); Require(names(page("hook"),"needs")=="ViceHook (it comes with VISE) missing","who asks for ViceHook is not told where it comes from: "+names(page("hook"),"needs"));
            done(mods.Install("kerosene",null)); done(mods.Install("hook",null)); Require(on("vise")=="gone" && row("kerosene").GetProperty("neededBy")[0].GetString()=="Hook User","VISE was installed although Kerosene has a ViceHook.");
            foreach(string both in new[]{ "both","both-asi" }) { fresh("Both"); Require(names(page(both),"also")=="Kerosene","the page promises: "+names(page(both),"also")); done(mods.Install(both,null)); Require(on("kerosene")=="on auto" && on("vise")=="gone","a mod for Kerosene and its ViceHook brought VISE too."); }
            fresh("Hook 2"); done(mods.Install("hook",null)); Require(on("vise")=="on auto","no ViceHook, and no VISE for it.");
            // Only "may need": shown with the sentence, never installed by itself.
            fresh("Either"); d=page("either"); Require(names(d,"maybe")=="VISE missing" && d.GetProperty("maybe")[0].GetProperty("words").GetString()=="VISE or ViceHook" && names(d,"also")=="","\"VISE or ViceHook\" is not offered as a choice: "+names(d,"maybe")+"/"+names(d,"also"));
            done(mods.Install("either",null)); Require(on("vise")=="gone" && asks()=="","something the page only may need was installed.");

            // The player's word holds: turned off, removed, or said not to be needed, before or after.
            fresh("Mine"); done(mods.Install("bikes",null)); done(mods.Toggle("vise",false)); done(mods.Repair()); done(mods.Install("free-a",null)); Require(on("vise")=="off auto" && asks()=="","VISE was turned on again after the player turned it off.");
            done(mods.Toggle("vise",true)); done(mods.Remove("vise")); done(mods.Toggle("bikes",false)); done(mods.Toggle("bikes",true)); Require(on("vise")=="gone","VISE came back after the player removed it.");
            Require(page("bikes").GetProperty("needs")[0].GetProperty("notNeeded").GetBoolean(),"the page forgot what the player said."); mods.SetNeeded("bikes","vise",true); Require(asks()=="Twelve Bikes>VISE" && !failed(),"a need that is open again is not shown: "+asks());
            done(mods.Repair()); Require(on("vise")=="on auto","Repair does not bring what a page asks for.");
            fresh("Before"); page("bikes"); mods.SetNeeded("bikes","vise",false); Require(names(view().GetProperty("detail"),"also")=="","the page still promises VISE."); done(mods.Install("bikes",null)); Require(on("bikes")=="on" && on("vise")=="gone" && mods.Store.Duplicate(profile.ModProfile).Find("bikes").NotNeeded.Single()=="vise","\"Not needed\" before an install did not hold.");
            // Installing one mod leaves alone what the player has made of the others (a profile of 1.3.62 knows no answers).
            mods.Store.Change(profile.ModProfile,p=>p.Find("bikes").NotNeeded=null); done(mods.Install("free-a",null)); Require(on("vise")=="gone" && asks()=="Twelve Bikes>VISE","an old profile's need was met without asking, or is not shown.");
            // One that cannot be had: the mod stays, and the player is told.
            fresh("Lost"); done(mods.Install("lost-need",null)); Require(on("lost-need")=="on" && File.Exists(Path.Combine(mods.Store.Live(profile.ModProfile),"mods","lost-need.asi")) && said().Contains("asks for Broken Kit, which could not be installed"),"a mod was lost over a need its page only writes of: "+said());
            // A program's page may name VISE for the mods it manages: offered, not brought.
            fresh("App"); done(mods.Install("app",null)); Require(on("vise")=="gone" && names(page("app"),"maybe")=="VISE missing","a program beside the game brought VISE into it.");

            // Warnings: with their evidence, and none without.
            fresh("Warn"); done(mods.Install("kerosene",null)); Require(warned(page("riptide"))=="Its author says: “Don't run it together with Kerosene.” Kerosene is on here.","a conflict is not told before an install: "+warned(page("riptide")));
            done(mods.Install("riptide",null)); Require(on("riptide")=="on" && warned(row("riptide")).Contains("Kerosene is on here") && warned(row("kerosene")).StartsWith("Riptide is on here"),"a conflict is not told in My mods, or stopped the install.");
            done(mods.Toggle("kerosene",false)); Require(warned(row("riptide"))=="" && warned(row("kerosene"))=="","a mod that is off is said to be in the way.");
            Require(warned(page("poor")).StartsWith("Only 1 of 4 players") && warned(page("half"))=="" && warned(page("free-a"))=="","reports: "+warned(page("poor"))+"/"+warned(page("half")));
            offer("half","Half","v1","A mod.","",new[]{ ("half.zip",Zip(("mods/half.asi","p"))) }); entries["half"]=entries["half"].Replace("\"gh\":{","\"gh\":{\"archived\":true,"); list(); Require(warned(page("half")).Contains("archived"),"an archived mod is not called one.");
            // Older than asked for: said with the way out, never updated unasked.
            vise("v0.9.5"); list(); fresh("Old"); done(mods.Install("vise",null)); vise("v0.10.0"); list(); done(mods.Install("news",null));
            Require(mods.Active.Find("vise").Version=="v0.9.5" && names(page("news"),"needs")=="VISE old" && warned(row("news"))=="It asks for VISE 0.9.9 or newer. This profile has v0.9.5." && row("news").GetProperty("warnings")[0].GetProperty("fix").GetProperty("version").GetString()=="v0.10.0","a VISE that is too old: "+names(page("news"),"needs")+"/"+warned(row("news")));
            done(mods.Install("vise","v0.10.0")); Require(warned(row("news"))=="","0.10.0 is taken for older than 0.9.9: "+warned(row("news")));
            foreach(var x in new[]{ ("v0.9.10","0.9.7",false), ("main","0.9.7",false), ("b6b7a3e1","0.9.7",false), ("v0.9.5-beta","0.9.7",true), ("GTA6-v0.9","0.9.7",true) }) Require(ModManager.Older(x.Item1,x.Item2)==x.Item3,x.Item1+" against "+x.Item2);
            // The list without its pages, or without the mod: what came for a need stays with it.
            fresh("Plain"); done(mods.Install("bikes",null)); done(mods.Install("free-a",null)); var whole=entries.ToDictionary(x=>x.Key,x=>x.Value); entries["bikes"]=entries["bikes"].Replace("Needs VISE.","").Replace("\"body\"","\"other\""); list();
            done(mods.Remove("free-a")); Require(on("vise")=="on auto","VISE went because the list came without descriptions."); entries.Remove("bikes"); list(); Require(warned(row("bikes")).StartsWith("No longer listed"),"an unlisted mod is not called one.");
            done(mods.Install("free-b",null)); done(mods.Remove("free-b")); Require(on("vise")=="on auto","VISE went because the mod that needs it is no longer listed."); entries=whole; list();

            // ---- Codes
            fresh("Friday"); done(mods.Install("kerosene",null)); string one=mods.Share(); Require(one.StartsWith("LIVELEEK1-"),"a code nothing needs more for cannot be read by older launchers.");
            done(mods.Install("bikes",null,ModInstallKind.ExtractPlugins)); done(mods.Install("speedo",null)); done(mods.Install("app",null)); mods.SetCompanionMode("app","before",true); mods.SetNeeded("speedo","kerosene",true);
            done(mods.Remove("kerosene")); done(mods.Install("kerosene",null)); done(mods.Toggle("kerosene",false)); done(mods.SetViseCoexist("standalone")); string two=mods.Share();
            Func<string> laid=()=>{ string live=mods.Store.Live(profile.ModProfile); return String.Join("|",Directory.GetFiles(live,"*.asi",SearchOption.AllDirectories).Select(x=>Path.GetRelativePath(live,x).Replace('\\','/')).OrderBy(x=>x,StringComparer.Ordinal)); }; string sent=laid();
            Require(two.StartsWith("LIVELEEK2-"),"the player's own choices are not in the code."); var read2=ModCode.Read(two);
            Require(read2.ViseCoexist=="standalone" && read2.Mods.Single(x=>x.Id=="bikes").Kind=="extract-plugins" && read2.Mods.Single(x=>x.Id=="vise").Auto && !read2.Mods.Single(x=>x.Id=="bikes").Auto && read2.Mods.Single(x=>x.Id=="speedo").NotNeeded.Single()=="kerosene" && !read2.Mods.Single(x=>x.Id=="kerosene").Enabled && read2.Mods.Single(x=>x.Id=="kerosene").Assets.Single().Sha256==Sha(served["kero.zip"]),"a code lost part of the profile.");
            string inside; { string b=two.Substring(10).Replace('-','+').Replace('_','/'); using(var packed=new BrotliStream(new MemoryStream(Convert.FromBase64String(b+new string('=',(4-b.Length%4)%4)).Skip(3).ToArray()),CompressionMode.Decompress)) using(var all=new MemoryStream()) { packed.CopyTo(all); inside=Encoding.Latin1.GetString(all.ToArray()); } }
            Require(!inside.Contains("before") && !inside.Contains("Chosen") && !inside.Contains(root,StringComparison.OrdinalIgnoreCase) && !inside.Contains(Environment.UserName,StringComparison.OrdinalIgnoreCase),"a code tells when a program starts, or something about the PC: "+inside);
            var big=new SharedProfile { Name="Big" }; for(int i=0;i<40;i++) big.Mods.Add(new SharedMod { Id="mod-"+i, Version="v1", Enabled=true, Assets={ new ModAsset { Name="a.zip", Sha256=Sha(BitConverter.GetBytes(i)) } } });
            int long1=ModCode.Write(big).Length; big.ViseCoexist="standalone"; int long2=ModCode.Write(big).Length; Require(long2<long1,"the new code is no shorter: "+long2+" against "+long1); Require(ModCode.Read(ModCode.Write(big)).Mods[39].Assets[0].Sha256==Sha(BitConverter.GetBytes(39)),"a hash changed on its way.");
            // Within a message, wrapped, quoted by words on both sides, and as a file.
            foreach(string c in new[]{ one,two }) foreach(string text in new[]{ "hey, my mods: "+c+" have fun with them", "LIVELEEK1- codes work like this:\r\n"+c.Insert(30,"\r\n").Insert(60,"\n")+"\r\nsee you", "("+c+")", "**"+c+"**" }) Require(ModCode.Read(text).Name=="Friday","a code in a message is not found: "+text.Substring(0,30));
            string file=Path.Combine(root,"mine"+ModCode.Extension); Require(mods.ShareFile()=="Friday"+ModCode.Extension,"the file's name."); mods.SaveShare(file); Require(File.ReadAllBytes(file).SequenceEqual(Encoding.ASCII.GetBytes(two)),"the file holds more than the code."); mods.OpenCode(file); Require(view().GetProperty("code").GetProperty("name").GetString()=="Friday","a saved file does not open."); mods.Close();
            File.WriteAllText(file,new string('A',300000)); Refuses("a file over the limit was read.",()=>mods.OpenCode(file));
            Action<string,SharedMod> bad=(what,x)=>{ x.Auto=true; if(x.Assets.Count==0) x.Assets.Add(new ModAsset { Name="a.zip", Sha256=new string('a',64) }); Refuses("a new code "+what,()=>ModCode.Read(ModCode.Write(new SharedProfile { Name="x", Mods={ x } }))); };
            bad("left the mods folder.",new SharedMod { Id="../x", Version="v1" }); bad("left the mods folder.",new SharedMod { Id="x", Version="..\\v1" }); bad("left the mods folder.",new SharedMod { Id="x", Version="v1", Assets={ new ModAsset { Name="../a.zip", Sha256=new string('a',64) } } });
            bad("brought an unknown install type.",new SharedMod { Id="x", Version="v1", Kind="run-it" }); bad("brought a name that is none.",new SharedMod { Id="x", Version="v1", NotNeeded={ "..\\x" } }); bad("read with half a hash.",new SharedMod { Id="x", Version="v1", Assets={ new ModAsset { Name="a.zip", Sha256=new string('a',62) } } });
            Refuses("a cut code was read.",()=>ModCode.Read(two.Substring(0,two.Length-5))); try { ModCode.Read("LIVELEEK3-abcdef"); throw new Exception("Mods: a later code was read."); } catch(InvalidDataException e) { Require(e.Message.Contains("newer Liveleek"),e.Message); }

            // Looking inside, beside the chosen profile; then a new profile as the sender had it, but for when a program starts.
            fresh("Mine too"); done(mods.Install("bikes",null)); mods.ReadCode(two); var look=view().GetProperty("code"); Func<string,string> state=id=>look.GetProperty("mods").EnumerateArray().Single(x=>x.GetProperty("id").GetString()==id).GetProperty("state").GetString();
            Require(state("bikes")=="same" && state("speedo")=="new" && look.GetProperty("fresh").GetProperty("mods").GetInt32()==5 && look.GetProperty("here").GetProperty("mods").GetInt32()==3,"the code is not compared with the profile: "+look);
            Directory.Delete(Path.Combine(mods.Store.LibraryRoot,"speedo"),true); again(); mods.ReadCode(two); look=view().GetProperty("code"); Require(look.GetProperty("here").GetProperty("download").GetString()=="1 KB to download.","the size to download: "+look.GetProperty("here"));
            // As on a friend's PC, where no profile has the mod yet.
            foreach(var x in mods.Store.Profiles()) mods.Store.Change(x.Id,p=>p.Mods.RemoveAll(m=>m.Id=="bikes"));
            done(mods.UseCode()); Require(mods.Active.Name=="Friday 2" && on("vise")=="on auto" && on("kerosene")=="off" && mods.Active.ViseCoexist=="standalone" && mods.Active.Find("bikes").InstallKind=="extract-plugins" && mods.Active.Find("speedo").NotNeeded.Single()=="kerosene","a code did not give the profile it was made from.");
            Require(laid()==sent,"the sender's install type did not reach the files: "+laid()+" instead of "+sent);
            Require(mods.ActiveCompanions().Single().Mode=="manual","a program from a code starts by itself.");
            // One whose recipe starts it in the game's place is no exception.
            offer("6mp-smp-launcher","6MP","v1","A launcher.","",new[]{ ("SMP-Launcher.exe",Encoding.ASCII.GetBytes("MZ inert")) }); list(); fresh("Six"); done(mods.Install("6mp-smp-launcher",null)); Require(mods.ActiveCompanions().Single().Mode=="handoff","the recipe's own start mode, which this test needs."); string six=mods.Share();
            mods.ReadCode(six); done(mods.UseCode()); Require(mods.ActiveCompanions().Single().Mode=="manual","a code made Play start another program.");

            // Into a profile: nothing goes back or away, and what is newer there is said to stay.
            fresh("Mix"); done(mods.Install("free-a",null)); done(mods.Install("bikes",null)); string old=mods.Share(); offer("free-a","Free A","v2","no VISE required","",new[]{ ("free-a2.zip",Zip(("mods/free-a.asi","two"))) }); list(); done(mods.Install("free-a",null)); done(mods.Install("free-b",null));
            done(mods.Remove("bikes")); mods.ReadCode(old); look=view().GetProperty("code"); Require(state("free-a")=="stays" && state("bikes")=="new","the page does not say what stays."); done(mods.UseCode(true));
            Require(mods.Active.Name=="Mix" && mods.Active.Find("free-a").Version=="v2" && on("free-b")=="on" && on("bikes")=="on" && on("vise")=="on auto" && said().Contains("Free A stays at v2"),"adding a code took something back: "+said());
            // Conflicts, unlisted mods and needs of a code are on the same page.
            fresh("Clash"); done(mods.Install("kerosene",null)); var clash=new SharedProfile { Name="Clash", Mods={ new SharedMod { Id="riptide", Version="v1", Enabled=true, Assets={ new ModAsset { Name="riptide.zip", Sha256=Sha(served["riptide.zip"]) } } }, new SharedMod { Id="bikes", Version="v1", Enabled=true, Assets={ new ModAsset { Name="bikes.zip", Sha256=Sha(served["bikes.zip"]) } } }, new SharedMod { Id="nobody", Version="v1", Enabled=true, Assets={ new ModAsset { Name="x.zip", Sha256=new string('a',64) } } } } };
            mods.ReadCode(ModCode.Write(clash)); look=view().GetProperty("code"); Require(warned(look.GetProperty("here")).Contains("Don't run it together with Kerosene.") && warned(look.GetProperty("fresh"))=="" && names(look.GetProperty("fresh"),"also")=="VISE" && !look.GetProperty("mods")[2].GetProperty("listed").GetBoolean(),"looking into a code hides a conflict, a need or an unlisted mod: "+look); mods.Close();
            // A version nobody offers any more: named, and the newest only when the player says so.
            Func<string> lost=()=>String.Join("|",view().GetProperty("lost").EnumerateArray().Select(x=>x.GetProperty("name").GetString()+" "+x.GetProperty("version").GetString()));
            var gone=new SharedProfile { Name="Gone", Mods={ new SharedMod { Id="free-a", Version="v0", Enabled=true, Assets={ new ModAsset { Name="free-a0.zip", Sha256=new string('a',64) } } }, new SharedMod { Id="free-b", Version="v0", Enabled=true, Assets={ new ModAsset { Name="free-b0.zip", Sha256=new string('a',64) } } } } };
            mods.ReadCode(ModCode.Write(gone)); mods.UseCode().Wait(); Require(failed() && said().Contains("Free A v0 is no longer offered") && mods.Active.Mods.Count==0 && lost()=="Free A v0|Free B v0","a version that is gone was replaced unasked, or not named: "+said());
            done(mods.TakeNewest("free-a")); Require(mods.Active.Find("free-a").Version=="v2" && lost()=="Free B v0","the newest was not taken."); mods.LeaveOut("free-b"); Require(lost()=="" && on("free-b")=="gone","a mod that was left out is still asked about.");

            // ---- What the player made of the other mods
            Func<string,string> at=x=>Path.Combine(mods.Store.Live(profile.ModProfile),x.Replace('/','\\'));
            Func<string,JsonElement> inCode=id=>view().GetProperty("code").GetProperty("mods").EnumerateArray().Single(x=>x.GetProperty("id").GetString()==id);
            Func<string,string,string,string,string> coded=(id,version,kind,asset)=>ModCode.Write(new SharedProfile { Name="Sent", Mods={ new SharedMod { Id=id, Version=version, Enabled=true, Kind=kind, Assets={ new ModAsset { Name=asset, Sha256=served.TryGetValue(asset,out var bytes) ? Sha(bytes) : new string('a',64) } } } } });
            offer("hooky","Hooky","v1","A mod.","",new[]{ ("hooky.zip",Raw("mods/hooky.asi",Dll(null,AsksHook))) }); offer("free-a","Free A","v1","no VISE required","",new[]{ ("free-a.zip",Zip(("mods/free-a.asi","free-a"))) }); list();
            // A profile of 1.3.62: its VISE is the Manager, Kerosene is off by the player, and two pages name mods it does not have on.
            fresh("Older"); foreach(string id in new[]{ "speedo","chain","free-a" }) done(mods.Install(id,null)); done(mods.Toggle("kerosene",false));
            mods.Store.Change(profile.ModProfile,p=>{ p.Mods.RemoveAll(x=>x.Id=="bikes"); foreach(var x in p.Mods) x.NotNeeded=x.Asked=null; });
            string wrong=Path.Combine(mods.Store.LibraryRoot,"vise","v0.10.0"); Directory.Delete(wrong,true); Install.Write(Path.Combine(wrong,"files","tools","vise","VISE-Manager.exe"),"exe");
            Install.Write(Path.Combine(wrong,"mod.json"),"{\"Id\":\"vise\",\"Name\":\"VISE\",\"Version\":\"v0.10.0\",\"Files\":[\"tools/vise/VISE-Manager.exe\"],\"InstallKind\":\"companion\",\"ToolExe\":\"tools/vise/VISE-Manager.exe\"}"); again();
            var mending=mods.Mend(); Require(mending!=null,"the wrong VISE is left."); done(mending);
            Require(File.Exists(at("vise_core.dll")) && on("kerosene")=="off auto" && on("bikes")=="gone","opening Play turned on a mod the player had off, or installed one: "+on("kerosene")+"/"+on("bikes")+", "+said());
            Require(asks().Contains("Better Speedometer>Kerosene") && asks().Contains("Chain>Twelve Bikes"),"what the pages ask for is not a question any more: "+asks());
            offer("free-a","Free A","v2","no VISE required","",new[]{ ("free-a2.zip",Zip(("mods/free-a.asi","two"))) });
            foreach(var x in new[]{ ("speedo","Better Speedometer","A dial. It needs Kerosene."), ("chain","Chain","Requires Twelve Bikes.") }) offer(x.Item1,x.Item2,"v2",x.Item3,"",new[]{ (x.Item1+"2.zip",Zip(("mods/"+x.Item1+".asi","two"))) });
            list(); done(mods.UpdateAll());
            Require(new[]{ "free-a","speedo","chain" }.All(x=>mods.Active.Find(x).Version=="v2") && on("kerosene")=="off auto" && on("bikes")=="gone","Update all did more than update: "+on("kerosene")+"/"+on("bikes")+", "+said());
            done(mods.Repair()); Require(on("kerosene")=="off auto" && on("bikes")=="on auto" && asks()=="Better Speedometer>Kerosene","Repair turned on what the player had off, or did not get what is missing: "+on("kerosene")+"/"+on("bikes")+"/"+asks());
            // VISE stays while a mod that is on has nothing else for it; Kerosene, which is off, is nothing.
            fresh("Hooked"); done(mods.Install("hooky",null)); done(mods.Install("kerosene",null)); done(mods.Toggle("kerosene",false)); done(mods.Install("free-b",null)); done(mods.Remove("free-b"));
            Require(on("vise")=="on auto" && !said().Contains("went with it"),"removing another mod took the VISE that Hooky runs on: "+said());
            done(mods.Toggle("hooky",false)); done(mods.Install("free-b",null)); done(mods.Remove("free-b")); Require(on("vise")=="on auto","VISE went because the mod that needs it is off for now.");
            done(mods.Toggle("hooky",true));
            // The same where a page names Kerosene besides, and nobody was asked yet (a profile of 1.3.62).
            fresh("Hooked 2"); done(mods.Install("both-asi",null)); done(mods.Toggle("kerosene",false)); done(mods.Install("free-b",null)); Require(on("vise")=="on auto","the VISE this test needs."); mods.Store.Change(profile.ModProfile,p=>{ foreach(var x in p.Mods) x.NotNeeded=null; });
            done(mods.Remove("free-b")); Require(on("vise")=="on auto","removing another mod took the VISE that Both Asi runs on."); fresh("Hooked"); done(mods.Install("hooky",null));
            // Files that were gone and are back: the page knows again who needs VISE.
            Directory.Delete(Path.Combine(mods.Store.LibraryRoot,"hooky"),true); again(); view(); done(mods.Repair());
            Require(String.Join("|",row("vise").GetProperty("neededBy").EnumerateArray().Select(x=>x.GetString()))=="Hooky","after Repair VISE can be turned off without a word of Hooky.");

            // ---- A code beside the player's other profiles
            offer("car","Car","v1","A car.","",new[]{ ("car.zip",Zip(("mods/car.asi","car"),("mods/car.ini","speed=1"))) }); offer("boat","Boat","v1","A boat.","",new[]{ ("boat.zip",Zip(("mods/boat.asi","boat"))) }); list();
            fresh("Own"); string own=profile.ModProfile; done(mods.Install("car",null)); done(mods.Install("boat",null,ModInstallKind.ExtractPlugins)); done(mods.Install("bikes",null,ModInstallKind.ExtractPlugins)); File.WriteAllText(at("mods/car.ini"),"speed=9 mine"); string placed=laid();
            foreach(var x in new[]{ ("car",ModInstallKind.ExtractPlugins,"Car"), ("boat",null,"Boat"), ("chain",null,"Chain") }) {
                mods.ReadCode(x.Item1=="chain" ? coded("chain","v2",null,"chain2.zip") : coded(x.Item1,"v1",x.Item2,x.Item1+".zip")); string promise=String.Join("|",inCode(x.Item1).GetProperty("asIn").EnumerateArray().Select(n=>n.GetString()));
                done(mods.UseCode()); string told=said(), used=profile.ModProfile; Require(mods.Active.Name.StartsWith("Sent") && (x.Item1=="chain" || promise=="Own" && told.Contains(x.Item3+" stays as it is installed in Own.")),"nobody says that a mod keeps the layout it has: "+promise+", "+told);
                profile.ModProfile=own; mods.Store.Sync(mods.Active); Require(laid()==placed && File.ReadAllText(at("mods/car.ini"))=="speed=9 mine","a friend's code moved the files of another profile: "+laid()+" instead of "+placed);
                // The new profile has them in the same places, and keeps them there when they must be fetched again.
                Directory.Delete(Path.Combine(mods.Store.LibraryRoot,x.Item1),true); profile.ModProfile=used; done(mods.Repair()); profile.ModProfile=own; mods.Store.Sync(mods.Active); Require(laid()==placed,"repairing the new profile moved the files of the old one: "+laid());
            }

            // Versions without an order: a commit is neither older nor newer, so the profile's own stays, both ways.
            foreach(var x in new[]{ ("reshade-effects","3f2a9101bc","8a12bcdef0"), ("reshade-effects","8a12bcdef0","3f2a9101bc"), ("car","3f00aa11bb","9a1b2c3d4e"), ("car","main","9a1b2c3d4e") }) {
                fresh("Commit"); mods.Store.Change(profile.ModProfile,p=>p.Mods.Add(new ProfileMod { Id=x.Item1, Name=x.Item1, Version=x.Item2, Enabled=true }));
                mods.ReadCode(coded(x.Item1,x.Item3,null,"x.zip")); Require(inCode(x.Item1).GetProperty("state").GetString()=="stays","the page says that "+x.Item3+" updates "+x.Item2+".");
                mods.UseCode(true).Wait(); Require(mods.Active.Find(x.Item1).Version==x.Item2,"a code may have put "+x.Item1+" back to an older version.");
            }
            offer("car","Car","v2","A car.","",new[]{ ("car2.zip",Zip(("mods/car.asi","car 2"))) }); list(); fresh("Numbers"); done(mods.Install("car","v1")); mods.ReadCode(coded("car","v2",null,"car2.zip")); Require(inCode("car").GetProperty("state").GetString()=="update","v2 is not taken for later than v1."); mods.Close();

            // "By hand only" holds for a code as well, whatever type it names; the player's own choice of a type goes past it.
            offer("vise-skate","Skate","v1","Skating.","",new[]{ ("skate.zip",Zip(("mods/skate.asi","s"))) }); list();
            foreach(string kind in new[]{ null,ModInstallKind.ExtractMods }) {
                fresh("Hand"); mods.ReadCode(coded("vise-skate","v1",kind,"skate.zip")); look=view().GetProperty("code");
                Require(inCode("vise-skate").GetProperty("state").GetString()=="barred" && inCode("vise-skate").GetProperty("blocked").GetString().Contains("Install it by hand") && look.GetProperty("fresh").GetProperty("mods").GetInt32()==0 && look.GetProperty("fresh").GetProperty("download").GetString()=="Nothing to download.","the page does not say that a mod is by hand only: "+look);
                mods.UseCode().Wait(); Require(on("vise-skate")=="gone" && failed() && said().Contains("Skate was left out.") && said().Contains("Install it by hand"),"a code got round \"By hand only\": "+said());
            }
            fresh("Hand"); done(mods.Install("vise-skate",null,ModInstallKind.ExtractMods)); offer("vise-skate","Skate","v2","Skating.","",new[]{ ("skate2.zip",Zip(("mods/skate.asi","s2"))) }); list(); mods.ReadCode(coded("vise-skate","v2",null,"skate2.zip"));
            Require(inCode("vise-skate").GetProperty("state").GetString()=="update","the player's own choice to install it does not count."); done(mods.UseCode(true)); Require(mods.Active.Find("vise-skate").Version=="v2","a mod the player installed by choice was not updated.");

            // A page's sentence offers a program, and does not bring one that Play would start.
            offer("frame-generation-but-better","Frame Generation But Better","v1","Frames.","",new[]{ ("fg-windows-x64.exe",Encoding.ASCII.GetBytes("MZ inert")) }); plain("asker","Asker","Requires Frame Generation But Better."); list();
            fresh("Asks"); Require(names(page("asker"),"also")=="" && names(page("asker"),"needs")=="" && names(page("asker"),"maybe")=="Frame Generation But Better missing","a program is not offered under \"May also need\": "+names(page("asker"),"also")+"/"+names(page("asker"),"needs")+"/"+names(page("asker"),"maybe"));
            done(mods.Install("asker",null)); done(mods.Repair()); Require(on("asker")=="on" && on("frame-generation-but-better")=="gone" && mods.ActiveCompanions().Count==0 && asks()=="","a sentence on a page made Play start a program: "+said());
            // One the profile has goes on starting as it does, and the page says so before.
            done(mods.Install("frame-generation-but-better",null)); Require(mods.ActiveCompanions().Single().Mode=="before","the recipe's own start mode, which this test needs.");
            offer("frame-generation-but-better","Frame Generation But Better","v2","Frames.","",new[]{ ("fg2-windows-x64.exe",Encoding.ASCII.GetBytes("MZ inert 2")) }); list(); mods.ReadCode(coded("frame-generation-but-better","v2",null,"fg2-windows-x64.exe"));
            Require(inCode("frame-generation-but-better").GetProperty("starts").GetString()=="before" && !WebHost.Markup().Contains("A program among them never starts by itself"),"the page promises that a program Play starts today does not start."); done(mods.UseCode(true)); Require(mods.ActiveCompanions().Single().Mode=="before" && mods.Active.Find("frame-generation-but-better").Version=="v2","an update through a code changed when a program starts.");

            // Stopped part way: what is there is named and chosen, and the code is still open to go on with.
            fresh("Before stop"); string before=profile.ModProfile;
            var halves=new SharedProfile { Name="Halfway", Mods={ ModCode.Read(coded("free-b","v1",null,"free-b.zip")).Mods[0], ModCode.Read(coded("poor","v1",null,"poor.zip")).Mods[0] } };
            Action<int> stopped=wait=>{
                mods.ReadCode(ModCode.Write(halves)); System.Threading.Tasks.Task work;
                // The server is held, so that the download is under way when Stop is pressed.
                lock(served) { work=mods.UseCode(); bool under=false; for(int i=0;i<800 && !(under=mods.Store.Profiles().Any(p=>p.Name=="Halfway" && p.Mods.Count==wait) && view().GetProperty("job") is var j && j.ValueKind!=JsonValueKind.Null && j.GetProperty("mod").ValueKind!=JsonValueKind.Null && j.GetProperty("mod").GetString()==halves.Mods[wait].Id);i++) Thread.Sleep(10); Require(under,"the download this test stops."); mods.Stop(); }
                work.Wait();
            };
            foreach(string id in new[]{ "free-b","poor" }) { string f=Path.Combine(mods.Store.LibraryRoot,id); if(Directory.Exists(f)) Directory.Delete(f,true); }
            again(); stopped(0); Require(said()=="Stopped." && profile.ModProfile==before && !mods.Store.Profiles().Any(p=>p.Name=="Halfway") && view().GetProperty("code").GetProperty("name").GetString()=="Halfway","Stop left an empty profile behind, or lost the code: "+said());
            done(mods.Install("free-b",null)); stopped(1);
            Require(mods.Active.Name=="Halfway" && said().StartsWith("Stopped. The new profile Halfway has 1 of the code's 2 mods.") && view().GetProperty("code").GetProperty("here").GetProperty("mods").GetInt32()==1,"after Stop nobody says what is there, or the code is gone: "+said());
            done(mods.UseCode(true)); Require(mods.Active.Name=="Halfway" && on("free-b")=="on" && on("poor")=="on" && mods.Store.Profiles().Count(p=>p.Name.StartsWith("Halfway"))==1,"a code that was stopped cannot be gone on with.");

            // A list that was not read yet says nothing of the mods.
            var first=new Install(Path.Combine(root,"first")); var blank=new ModManager(first,()=>new Profile(),()=>{ },()=>false); blank.ReadCode(two); look=JsonSerializer.SerializeToElement(blank.View()).GetProperty("code");
            Require(look.GetProperty("unread").GetBoolean() && look.GetProperty("name").GetString()=="Friday" && !look.TryGetProperty("mods",out _),"without a list every mod of a code is said to be gone: "+look);

            // A text made to be slow is refused at once, and a long code broken into lines still reads.
            var many=new SharedProfile { Name="Long" }; for(int i=0;i<500;i++) { var x=new SharedMod { Id="mod-"+i, Version="v1", Enabled=true, Auto=true }; for(int k=0;k<8;k++) x.Assets.Add(new ModAsset { Name=k+".zip", Sha256=Sha(BitConverter.GetBytes(i*8+k)) }); many.Mods.Add(x); }
            string longest=ModCode.Write(many); Require(longest.Length>150000 && ModCode.Read("look: "+String.Join("\r\n",longest.Chunk(76).Select(x=>new string(x)))).Mods.Count==500,"the longest code broken into lines is not read.");
            foreach(string part in new[]{ "LIVELEEK1- a b c d e f g h ","LIVELEEK1- ","LIVELEEK1-","LIVELEEK2-"+new string('a',90)+" ","LIVELEEK1-"+new string('a',99)+" "+new string('b',99999)+" ","a " }) foreach(int most in new[]{ 200000,1<<20 }) {
                string text="LIVELEEK1- "+String.Concat(Enumerable.Repeat(part,Math.Max(1,most/part.Length-9))); var clock=System.Diagnostics.Stopwatch.StartNew(); Refuses("a text without a code was read.",()=>ModCode.Read(text)); Require(clock.ElapsedMilliseconds<2000,"a text made for it stops the window for "+clock.ElapsedMilliseconds+" ms: "+part);
            }
        }
        /// 1.3.62: VISE + Kerosene co-existence (bridge vs standalone), dynamic mod classifier,
        /// Install-as overrides, companion/installer staging outside live\, and tar.exe archive support.
        static void CoexistAndClassifierTests(string root) {
            // 1. Dynamic classifier
            var sixmp=new CatalogMod { Id="6mp-smp-launcher", Name="6MP", Category="multiplayer", Description="A Rust/Tauri launcher that installs the right SMP version and joins dedicated servers and starts the game through larp." };
            var cls6=ModClassifier.Classify(sixmp);
            Require(cls6.Kind==ModInstallKind.Companion && cls6.CompanionMode=="handoff" && cls6.Installable,"6MP should classify as companion handoff: "+cls6.Kind+"/"+cls6.CompanionMode);
            var vimp=new CatalogMod { Id="vi-mp", Name="VI:MP", Category="multiplayer", Description="vimp.asi ViceHook client plugin + vimp.exe to browse servers and direct connect." };
            var clsVimp=ModClassifier.Classify(vimp);
            Require(clsVimp.Kind==ModInstallKind.Companion && clsVimp.CompanionMode=="handoff","VI:MP should classify as companion handoff even when mentioning .asi/ViceHook: "+clsVimp.Kind);
            var vimpLayout=ModLayout.Arrange("vi-mp",new[]{"vimp-server.exe","vimp.exe","vimp.asi"},_=>null,null,ModInstallKind.Companion,"handoff");
            Require(vimpLayout.ToolExe=="tools/vi-mp/vimp.exe","VI:MP should choose vimp.exe over vimp-server.exe: "+vimpLayout.ToolExe);
            var duomp=new CatalogMod { Id="verity-online", Name="Duomp", Category="multiplayer", Description="Download Duomp.zip and extract into mods/, or optionally use DuompLauncher.exe." };
            Require(ModClassifier.Classify(duomp).Kind==ModInstallKind.Mods,"Duomp with direct Duomp.zip should classify as runtime mod: "+ModClassifier.Classify(duomp).Kind);
            var instMod=new CatalogMod { Id="some-setup", Name="Setup Tool", Category="other", Description="Run the installer wizard (Setup.exe) to set up this tool." };
            Require(ModClassifier.Classify(instMod).Kind==ModInstallKind.Installer,"installer mod was not classified as installer.");
            var srvMod=new CatalogMod { Id="vimp-srv", Name="Dedicated Server", Category="multiplayer", Description="Dedicated server only framework to host a dedicated server." };
            var clsSrv=ModClassifier.Classify(srvMod);
            Require(clsSrv.Kind==ModInstallKind.ServerOnly && !clsSrv.Installable,"server-only mod was not tagged server-only.");
            var texMod=new CatalogMod { Id="hd-tex", Name="HD Textures", Category="graphics", Description="Drop .dgtex files into mods/textures for vise-textures." };
            Require(ModClassifier.Classify(texMod).Kind==ModInstallKind.ExtractStream,"texture pack was not tagged extract-stream.");

            // 2. Forced install-type overrides
            var compLayout=ModLayout.Arrange("6mp-smp-launcher",new[]{"SMP/SMP-Launcher.exe","SMP/WebView2Loader.dll","SMP/unins000.exe"},_=>null,null,ModInstallKind.Companion,"handoff");
            Require(compLayout.Refused==null && compLayout.ToolExe=="tools/6mp-smp-launcher/SMP-Launcher.exe" && compLayout.CompanionMode=="handoff","companion override layout failed: "+compLayout.Refused+" "+compLayout.ToolExe);
            var instLayout=ModLayout.Arrange("my-setup",new[]{"MyModSetup.exe"},_=>null,null,ModInstallKind.Installer);
            Require(instLayout.Refused==null && instLayout.InstallerFile=="tools/my-setup/installer/MyModSetup.exe","installer override layout failed.");
            var streamLayout=ModLayout.Arrange("hd-tex",new[]{"pack/road.dgtex","pack/cars.ytd"},_=>null,null,ModInstallKind.ExtractStream);
            Require(streamLayout.Refused==null && streamLayout.Files["pack/road.dgtex"]=="mods/textures/road.dgtex" && streamLayout.Files["pack/cars.ytd"]=="mods/stream/cars.ytd" && streamLayout.Needs.Contains(ModLayout.Vise),"stream override layout failed.");
            var rootLayout=ModLayout.Arrange("custom",new[]{"wrap/foo.ini","wrap/sub/bar.bin"},_=>null,null,ModInstallKind.ExtractRoot);
            Require(rootLayout.Refused==null && rootLayout.Files["wrap/foo.ini"]=="foo.ini" && rootLayout.Files["wrap/sub/bar.bin"]=="sub/bar.bin","extract-root override failed.");
            Require(ModAssets.Usable("Mod.7z") && ModAssets.Usable("Mod.rar") && !ModAssets.Usable("App.exe") && ModAssets.Usable("App.exe",ModInstallKind.Companion) && ModAssets.Usable("Setup.msi",ModInstallKind.Installer),"ModAssets.Usable rules.");

            // 3. VISE + Kerosene co-existence (bridge vs standalone) + companion staging outside live\
            var install=new Install(root); var store=new ModStore(install.Root);
            var prof=store.Create("Coexist");
            Action<string,string,string,string,(string Place,string Text)[]> addLib=(id,name,kind,toolExe,files)=>{
                string folder=Path.Combine(store.LibraryRoot,id,"v1");
                foreach(var f in files) { string to=Path.Combine(folder,"files",f.Place.Replace('/','\\')); Directory.CreateDirectory(Path.GetDirectoryName(to)); File.WriteAllText(to,f.Text); }
                Install.Write(Path.Combine(folder,"mod.json"),new JsonCodec().Serialize(new LibraryMod {
                    Id=id, Name=name, Version="v1", Repo="someone/"+id, InstallKind=kind, ToolExe=toolExe, CompanionMode=toolExe!=null?"handoff":null,
                    HasViceHook=files.Any(f=>f.Place.Equals("mods/ViceHook.dll",StringComparison.OrdinalIgnoreCase)),
                    Files=files.Select(f=>f.Place).ToList(), Needs=new List<string>(), Assets=new List<ModAsset>(), LeftOut=new List<string>()
                }));
                store.Change(prof.Id,x=>x.Mods.Add(new ProfileMod { Id=id, Name=name, Version="v1", Enabled=true }));
            };
            addLib("vise","VISE",ModInstallKind.ExtractRoot,null,new[]{ ("vise_core.dll","core"), ("xinput1_4.dll","proxy"), ("ViceHook.dll","vise-bridge"), ("plugins/vise-luau.asi","luau"), ("plugins/vise-menu.asi","menu") });
            addLib("kerosene","Kerosene",ModInstallKind.Mods,null,new[]{ ("mods/ViceHook.dll","standalone-vh"), ("mods/Kerosene.asi","k-asi"), ("mods/Kerosene/state.ini","s=1") });
            addLib("6mp-smp-launcher","6MP",ModInstallKind.Companion,"tools/6mp-smp-launcher/6mp.exe",new[]{ ("tools/6mp-smp-launcher/6mp.exe","exe") });

            // Default: bridge mode — duplicate mods/ViceHook.dll suppressed, Kerosene routed to plugins/, 6MP staged under <profile>\tools\ (not live\).
            var bridgePlan=store.Sync(store.Profile(prof.Id));
            string live=store.Live(prof.Id), profDir=store.ProfileFolder(prof.Id);
            Require(bridgePlan.HasViseAndViceHook && bridgePlan.ViseCoexistMode=="bridge","VISE+Kerosene did not default to bridge mode.");
            Require(File.Exists(Path.Combine(live,"ViceHook.dll")) && !File.Exists(Path.Combine(live,"mods","ViceHook.dll")),"bridge mode left duplicate mods/ViceHook.dll.");
            Require(File.Exists(Path.Combine(live,"plugins","Kerosene.asi")) && File.Exists(Path.Combine(live,"plugins","Kerosene","state.ini")),"bridge mode did not route Kerosene into plugins/.");
            Require(File.Exists(Path.Combine(profDir,"tools","6mp-smp-launcher","6mp.exe")) && !Directory.Exists(Path.Combine(live,"tools")),"companion app leaked into live\\.");
            Require(bridgePlan.Companions.Count==1 && bridgePlan.Companions[0].Mode=="handoff","companion entry not planned.");

            // Standalone mode — keeps mods/ViceHook.dll, mods/Kerosene.asi, and plugins/vise-menu.asi (both menus share one window), suppresses VISE's duplicate root ViceHook.dll.
            store.Change(prof.Id,x=>x.ViseCoexist="standalone");
            var standPlan=store.Sync(store.Profile(prof.Id));
            Require(standPlan.HasViseAndViceHook && standPlan.ViseCoexistMode=="standalone","standalone mode did not activate.");
            Require(!File.Exists(Path.Combine(live,"ViceHook.dll")) && File.Exists(Path.Combine(live,"plugins","vise-menu.asi")),"standalone mode did not drop duplicate ViceHook.dll or keep vise-menu.asi.");
            Require(File.Exists(Path.Combine(live,"mods","ViceHook.dll")) && File.Exists(Path.Combine(live,"mods","Kerosene.asi")),"standalone mode did not keep mods/ViceHook.dll and Kerosene.asi.");

            // 4. tar.exe archive unpacking (.tar.gz)
            string srcDir=Path.Combine(root,"tar-src"), tgz=Path.Combine(root,"sample.tar.gz"), outDir=Path.Combine(root,"tar-out");
            Directory.CreateDirectory(Path.Combine(srcDir,"mods"));
            File.WriteAllText(Path.Combine(srcDir,"mods","hello.asi"),"asi-bytes");
            var psi=new System.Diagnostics.ProcessStartInfo(Path.Combine(Environment.SystemDirectory,"tar.exe")) { UseShellExecute=false, CreateNoWindow=true };
            psi.ArgumentList.Add("-czf"); psi.ArgumentList.Add(tgz); psi.ArgumentList.Add("-C"); psi.ArgumentList.Add(srcDir); psi.ArgumentList.Add("mods/hello.asi");
            using(var p=System.Diagnostics.Process.Start(psi)) { p.WaitForExit(); Require(p.ExitCode==0,"tar.exe could not create sample.tar.gz"); }
            var unpacked=ModCatalog.Unpack(tgz,outDir,CancellationToken.None);
            Require(unpacked.Contains("mods/hello.asi") && File.ReadAllText(Path.Combine(outDir,"mods","hello.asi"))=="asi-bytes","tar.exe unpack failed.");

            // 5. Dynamic multiplayer username discovery (INI, JSON, companion tools\, env vars, non-MP guards)
            var envProf=new ModProfile { Id="envp", Name="Env", Mods=new List<ProfileMod> {
                new ProfileMod { Id="6mp-smp-launcher", Name="6MP", Enabled=true },
                new ProfileMod { Id="vimp-vimp", Name="VIMP", Enabled=true }
            } };
            var envNames=ModNames.Environment(envProf,"VicePlayer");
            Require(envNames["SMP_NICKNAME"]=="VicePlayer" && envNames["VIMP_NAME"]=="VicePlayer","6MP/VIMP env vars were not populated.");

            // Unknown MP mod with INI ([server] name trap + [player] name target)
            addLib("vice-net-mp","ViceNet MP",ModInstallKind.Mods,null,new[]{ ("mods/ViceNet.asi","asi"), ("mods/ViceNet/client.ini","[server]\r\nname = Vice Public\r\n[player]\r\nname = Guest\r\n") });
            // Unknown MP mod with JSON ("name" trap + "playerName" target)
            addLib("palm-online","Palm Online",ModInstallKind.Mods,null,new[]{ ("mods/PalmOnline.asi","asi"), ("mods/PalmOnline/profile.json","{\n  \"name\": \"Palm Server\",\n  \"playerName\": \"OldNick\"\n}\n") });
            // Non-MP visual mod with generic `name` key (must NOT be touched!)
            addLib("sunset-visuals","Sunset Visuals",ModInstallKind.Mods,null,new[]{ ("mods/Sunset.asi","asi"), ("mods/Sunset/preset.ini","name = MiamiGlow\n") });
            // Companion MP mod with config in tools\<id>\larp-coop-launcher.ini
            addLib("larp-coop","larp-coop",ModInstallKind.Companion,"tools/larp-coop/coop-launcher.exe",new[]{ ("tools/larp-coop/coop-launcher.exe","exe"), ("tools/larp-coop/larp-coop-launcher.ini","mode=host_play\nplayer_name=Player1\n") });
            store.Sync(store.Profile(prof.Id));
            var dynChanged=store.WriteNames(store.Profile(prof.Id),"Jason86");
            Require(dynChanged.Contains("ViceNet MP") && dynChanged.Contains("Palm Online") && dynChanged.Contains("larp-coop") && !dynChanged.Contains("Sunset Visuals"),
                "dynamic name targets mismatch: "+String.Join("|",dynChanged));
            string iniAfter=File.ReadAllText(Path.Combine(live,"mods","ViceNet","client.ini"));
            Require(iniAfter.Contains("[server]\r\nname = Vice Public\r\n") && iniAfter.Contains("[player]\r\nname = Jason86\r\n"),"INI dynamic write damaged [server] or missed [player]: "+iniAfter);
            string jsonAfter=File.ReadAllText(Path.Combine(live,"mods","PalmOnline","profile.json"));
            Require(jsonAfter.Contains("\"name\": \"Palm Server\"") && jsonAfter.Contains("\"playerName\": \"Jason86\""),"JSON dynamic write damaged name or missed playerName: "+jsonAfter);
            Require(File.ReadAllText(Path.Combine(live,"mods","Sunset","preset.ini"))=="name = MiamiGlow\n","non-MP generic name key was wrongly modified.");
            Require(File.ReadAllText(Path.Combine(profDir,"tools","larp-coop","larp-coop-launcher.ini")).Contains("player_name=Jason86"),"companion tools\\ config was not updated dynamically.");

            // 6. VISE v1.0.1 asset scoring (Runner-Bundle over Manager) & ViseBridge registration
            var viseAssets=ModAssets.Candidates(new[]{"SHA256SUMS.txt","VISE-Developer-SDK-1.0.1-windows-x64.zip","VISE-Kelvaroq-1.0.1-windows-x64.zip","VISE-Manager-1.0.1-windows-x64.zip","VISE-Runner-Bundle-1.0.1-windows-x64.zip"},"vise",null);
            Require(viseAssets.Count>0 && viseAssets[0][0]=="VISE-Runner-Bundle-1.0.1-windows-x64.zip","VISE should pick Runner-Bundle over Manager: "+(viseAssets.Count>0?viseAssets[0][0]:"none"));
            Directory.CreateDirectory(Path.Combine(install.Root,"bin"));
            string gameDir=Path.Combine(install.Root,"game"); Directory.CreateDirectory(gameDir);
            File.WriteAllText(Path.Combine(gameDir,Install.GameName),"inert");
            var viseProf=new Profile { Game=gameDir, ModsEnabled=true, ModProfile=prof.Id };
            string fakeMgr=Path.Combine(root,"vise-mgr","manager-settings.json");
            Directory.CreateDirectory(Path.GetDirectoryName(fakeMgr));
            File.WriteAllText(fakeMgr,"{\"last_runner\":\"\",\"custom_runners\":[\"C:\\\\OtherRunner\"],\"theme\":\"vice-dusk\"}");
            string chosenRunner=ViseBridge.Sync(install,viseProf,store,fakeMgr);
            Require(chosenRunner.Equals(Path.GetFullPath(live),StringComparison.OrdinalIgnoreCase),"ViseBridge should register active VISE profile live\\: "+chosenRunner);
            Require(File.Exists(Path.Combine(install.Root,"bin","PLAY.cmd")) && File.Exists(Path.Combine(live,"PLAY.cmd")) && File.ReadAllText(Path.Combine(live,"PLAY.cmd")).Contains("--play"),"ViseBridge did not write PLAY.cmd.");
            Require(File.ReadAllText(Path.Combine(install.Root,"bin","game-dir.txt")).Trim()==gameDir,"ViseBridge did not write bin\\game-dir.txt.");
            string mgrJson=File.ReadAllText(fakeMgr);
            Require(mgrJson.Contains("OtherRunner") && mgrJson.Contains("vice-dusk") && mgrJson.Contains(prof.Id),"ViseBridge lost existing settings or missed Liveleek runner: "+mgrJson);
        }
    }
}
