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
                try { Lists(root,port,served); Whole(Path.Combine(root,"mods-test"),served); CoexistAndClassifierTests(Path.Combine(root,"coexist-test")); } finally { ModCatalog.Reroute=null; web.Stop(); }
            }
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
                {"VISE.zip",Zip(("VISE/vise_core.dll","core"),("VISE/xinput1_4.dll","proxy"),("VISE/vise.ini","[a]"),("VISE/plugins/vise-luau.asi","luau"))} };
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
        /// 1.3.62: VISE + Kerosene co-existence (bridge vs standalone), dynamic mod classifier,
        /// Install-as overrides, companion/installer staging outside live\, and tar.exe archive support.
        static void CoexistAndClassifierTests(string root) {
            // 1. Dynamic classifier
            var sixmp=new CatalogMod { Id="6mp-smp-launcher", Name="6MP", Category="multiplayer", Description="A Rust/Tauri launcher that installs the right SMP version and joins dedicated servers and starts the game through larp." };
            var cls6=ModClassifier.Classify(sixmp);
            Require(cls6.Kind==ModInstallKind.Companion && cls6.CompanionMode=="handoff" && cls6.Installable,"6MP should classify as companion handoff: "+cls6.Kind+"/"+cls6.CompanionMode);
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

            // Standalone mode — keeps mods/ViceHook.dll and mods/Kerosene.asi, suppresses VISE's duplicate ViceHook.dll and vise-menu.asi.
            store.Change(prof.Id,x=>x.ViseCoexist="standalone");
            var standPlan=store.Sync(store.Profile(prof.Id));
            Require(standPlan.HasViseAndViceHook && standPlan.ViseCoexistMode=="standalone","standalone mode did not activate.");
            Require(!File.Exists(Path.Combine(live,"ViceHook.dll")) && !File.Exists(Path.Combine(live,"plugins","vise-menu.asi")),"standalone mode left VISE duplicate bridge or vise-menu.");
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
        }
    }
}
