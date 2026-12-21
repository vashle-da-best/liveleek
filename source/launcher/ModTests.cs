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

        internal static void Run(string root) {
            Layouts(); Versions();
            var served=new Dictionary<string,byte[]>();
            using(var web=new HttpListener()) {
                int port; { var probe=new System.Net.Sockets.TcpListener(IPAddress.Loopback,0); probe.Start(); port=((IPEndPoint)probe.LocalEndpoint).Port; probe.Stop(); }
                web.Prefixes.Add("http://127.0.0.1:"+port+"/"); web.Start();
                new Thread(()=>{ try { while(true) { var c=web.GetContext(); byte[] data; lock(served) served.TryGetValue(Uri.UnescapeDataString(c.Request.Url.AbsolutePath.Substring(1)),out data);
                    if(data==null) c.Response.StatusCode=404; else { c.Response.ContentLength64=data.Length; c.Response.OutputStream.Write(data,0,data.Length); } c.Response.Close(); } } catch(Exception e) when(e is HttpListenerException || e is ObjectDisposedException || e is InvalidOperationException) { } }) { IsBackground=true }.Start();
                ModCatalog.Reroute=url=>new Uri("http://127.0.0.1:"+port+"/"+Uri.EscapeDataString(url.Split('/').Last()));
                try { Whole(Path.Combine(root,"mods-test"),served); } finally { ModCatalog.Reroute=null; web.Stop(); }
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
            File.WriteAllText(at("load-report.json"),"{\"done\":false,\"files\":[{\"file\":\"mods/ViceHook.dll\",\"state\":\"loaded\"},{\"file\":\"mods/Menu.asi\",\"state\":\"loading\"}]}");
            Require(view().GetProperty("installed").EnumerateArray().Single(x=>x.GetProperty("id").GetString()=="menu").GetProperty("problem").GetString().Contains("closed while"),"the mod that ended the game is not named.");
            // The page reads profiles while the worker writes them, and one that cannot be read keeps its mods' files.
            var writing=System.Threading.Tasks.Task.Run(()=>{ for(int i=0;i<150;i++) mods.Store.Change(id,x=>x.Find("menu").Previous=i%2==0?"v1.0":null); });
            while(!writing.IsCompleted) Require(mods.Store.Profiles().Count==4,"a profile vanished while it was saved.");
            writing.Wait(); string damaged=Path.Combine(mods.Store.ProfileFolder(id),"profile.json"), whole=File.ReadAllText(damaged);
            foreach(var other in mods.Store.Profiles().Where(x=>x.Id!=id)) mods.Store.Change(other.Id,x=>x.Mods.Clear());
            File.WriteAllText(damaged,"{"); mods.Store.Tidy(); File.WriteAllText(damaged,whole);
            Require(mods.Store.Library("menu","v1.1")!=null,"a damaged profile cost its mods' files.");
            // ReShade comes as a setup program with a zip at its end; it is unpacked, never run.
            string setup=Path.Combine(root,"setup.exe"); File.WriteAllBytes(setup,Encoding.ASCII.GetBytes("MZ stub PK\u0003\u0004 not yet ").Concat(Zip(("ReShade32.dll","32"),("ReShade64.dll","64"))).ToArray());
            var reshade=mods.Catalog.Find("reshade"); var inside=ModCatalog.Unpack(setup,Path.Combine(root,"setup"),CancellationToken.None);
            Require(String.Join(",",ModStore.Lay(reshade,inside,root,null).Files.Select(x=>x.Key+">"+x.Value))=="ReShade64.dll>dxgi.dll","ReShade was not taken from its setup.");
            Launch(install,profile,id);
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
    }
}
