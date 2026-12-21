using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.Json;

namespace Liveleek {
    // Inert test: exercises the C# browser contract without starting Photino or LARP.
    internal static class WebBridgeTests {
        static IEnumerable<JsonElement> Nodes(JsonElement root) {
            if(root.ValueKind!=JsonValueKind.Object) yield break;
            if(root.TryGetProperty("type",out _)) yield return root;
            if(root.TryGetProperty("children",out var children))
                foreach(var c in children.EnumerateArray()) foreach(var n in Nodes(c)) yield return n;
            if(root.TryGetProperty("rows",out var rows))
                foreach(var row in rows.EnumerateArray()) foreach(var cell in row.EnumerateArray())
                    foreach(var n in Nodes(cell.GetProperty("node"))) yield return n;
        }
        static void Require(bool condition,string message) { if(!condition) throw new Exception(message); }
        internal static void Run(string report) {
            string root=Path.Combine(Path.GetTempPath(),"liveleek-bridge-test-"+Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(root);
            try {
                ModTests.Run(root);
                var install=new Install(root);
                // A list of its own, just read: the page asks no server for one.
                Install.Write(Path.Combine(root,"mods","catalog","mods.json"),"{\"mods\":[{\"id\":\"a-mod\",\"name\":\"<b>A mod</b>\",\"repo\":\"a/b\",\"category\":\"fun\"}]}");
                using(var host=new Launcher(install,new Profile(),"Test",true)) {
                    JsonElement Dispatch(object request)=>JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(request)));
                    JsonElement Navigate(string page)=>Dispatch(new {kind="navigate",page});
                    var home=Dispatch(new {kind="ready"});
                    Require(home.GetProperty("ready").GetBoolean()==false,"An empty installation was marked ready.");
                    home=Dispatch(new {kind="console",value="Xbox Series S"});
                    Require(install.Read().Console=="series-s","Play console did not save.");
                    var settings=Navigate("Settings");
                    var controls=Nodes(settings.GetProperty("tree")).ToList();
                    var console=controls.Single(n=>n.GetProperty("type").GetString()=="select" &&
                        n.GetProperty("options").EnumerateArray().Any(o=>o.GetString()=="Xbox Series X"));
                    var id=console.GetProperty("id").GetInt32();
                    Dispatch(new {kind="set",id,value=0});
                    Require(install.Read().Console=="series-x","Settings console did not reach the original save handler.");
                    foreach(string tab in new[]{"Performance","Game","Advanced","Controls"}) {
                        settings=Dispatch(new {kind="poll"});
                        var button=Nodes(settings.GetProperty("tree")).Single(n=>n.GetProperty("type").GetString()=="button" && n.GetProperty("text").GetString()==tab);
                        settings=Dispatch(new {kind="click",id=button.GetProperty("id").GetInt32()});
                        Require(Nodes(settings.GetProperty("tree")).Any(n=>n.GetProperty("type").GetString()=="button" &&
                            n.GetProperty("text").GetString()==tab && n.GetProperty("selected").GetBoolean()),"Failed settings tab: "+tab);
                    }
                    foreach(string page in new[]{"Setup","Files","Activity","Updates"}) {
                        var result=Navigate(page);
                        Require(Nodes(result.GetProperty("tree")).Any(n=>n.GetProperty("type").GetString()=="button"),"Empty page: "+page);
                    }
                    var modsPage=Navigate("Mods").GetProperty("mods");
                    Require(modsPage.GetProperty("enabled").GetBoolean() && modsPage.GetProperty("profile").ValueKind==JsonValueKind.Null && modsPage.GetProperty("cards").GetArrayLength()==3,"The Mods page is wrong for a fresh install.");
                    modsPage=Dispatch(new {kind="mods",action="look",text="A MOD",category="fun",sort="name",all=true,limit=24}).GetProperty("mods");
                    Require(modsPage.GetProperty("cards").GetArrayLength()==1 && modsPage.GetProperty("cards")[0].GetProperty("id").GetString()=="a-mod","The mod search is wrong.");
                    modsPage=Dispatch(new {kind="mods",action="profile-new",name="Night drive"}).GetProperty("mods");
                    Require(install.Read().ModProfile=="night-drive" && modsPage.GetProperty("profiles")[0].GetProperty("name").GetString()=="Night drive","A new mod profile was not chosen and saved.");
                    Dispatch(new {kind="mods",action="switch",value=false});
                    Require(!install.Read().ModsEnabled,"The Mods switch did not save.");
                    // Verify Hardware Wizard tab navigation & preset recommendations across GPU tiers.
                    var setupPage=Navigate("Setup");
                    var setupNodes=Nodes(setupPage.GetProperty("tree")).ToList();
                    Require(setupNodes.Any(n=>n.GetProperty("type").GetString()=="button" && n.GetProperty("text").GetString()=="Hardware Wizard"),"Hardware Wizard tab missing on Setup.");
                    Require(setupNodes.Any(n=>n.GetProperty("type").GetString()=="button" && n.GetProperty("text").GetString()=="Manual & Tools"),"Manual & Tools tab missing on Setup.");
                    var nextBtn=setupNodes.Single(n=>n.GetProperty("type").GetString()=="button" && n.GetProperty("text").GetString().StartsWith("Next: Target FPS"));
                    setupPage=Dispatch(new {kind="click",id=nextBtn.GetProperty("id").GetInt32()});
                    Require(Nodes(setupPage.GetProperty("tree")).Any(n=>n.GetProperty("type").GetString()=="select" && n.GetProperty("name").GetString()=="Target base framerate preset"),"Wizard step 2 preset selector missing.");

                    // Pure HardwareAdvisor tier matrix checks (no live hardware dependency).
                    var rtx5070=LiveleekHardware.HardwareAdvisor.Classify("NVIDIA GeForce RTX 5070",12288,true,12288,"AMD Ryzen 7 5800X3D",16,64,3440,1440,170,true);
                    var rec5070=LiveleekHardware.HardwareAdvisor.Recommend(rtx5070);
                    Require(rtx5070.SupportsHardwareOmm && rtx5070.SupportsDlssMfg && !rtx5070.IsLegacyWarningGpu,"RTX 5070 capability flags wrong.");
                    Require(rec5070.Presets.Any(p=>p.TargetBaseFps==60) && rec5070.Presets.Any(p=>p.TargetBaseFps==30),"RTX 5070 should offer both 60 FPS and 30 FPS presets.");
                    Require(rec5070.Presets.First(p=>p.RayTracing).Advanced.TryGetValue("LARP_RT_OMM_REPLACE",out var omm5070) && omm5070=="1","RTX 5070 RT preset should enable Hardware OMM.");
                    Require(rec5070.FrameGenChoices.Any(f=>f.FrameGen=="4x" && f.Generator=="dlss"),"RTX 5070 should offer DLSS MFG 4x.");

                    var rtx4090=LiveleekHardware.HardwareAdvisor.Classify("NVIDIA GeForce RTX 4090",24576,true,24576,"AMD Ryzen 7 9800X3D",16,64,2560,1440,165,true);
                    var rec4090=LiveleekHardware.HardwareAdvisor.Recommend(rtx4090);
                    Require(rec4090.CanHit60Base && rec4090.Presets.Any(p=>p.TargetBaseFps==60 && p.RayTracing) && rec4090.Presets.Any(p=>p.TargetBaseFps==30),"RTX 4090 should offer 60 FPS RT-On and 30 FPS Quality presets.");

                    var rtx2060=LiveleekHardware.HardwareAdvisor.Classify("NVIDIA GeForce RTX 2060",6144,false,256,"Intel Core i5-10400",12,16,1920,1080,144,false);
                    var rec2060=LiveleekHardware.HardwareAdvisor.Recommend(rtx2060);
                    Require(!rtx2060.IsLegacyWarningGpu && !rtx2060.SupportsHardwareOmm && rec2060.Presets.Any(p=>p.TargetBaseFps==30),"RTX 2060 should be modern 20-series without OMM.");
                    Require(!rec2060.Presets[0].Advanced.ContainsKey("LARP_RT_OMM_REPLACE"),"RTX 2060 must not enable Hardware OMM.");

                    var gtx1080=LiveleekHardware.HardwareAdvisor.Classify("NVIDIA GeForce GTX 1080 Ti",11264,false,256,"Intel Core i7-7700K",8,16,1920,1080,60,false);
                    var rec1080=LiveleekHardware.HardwareAdvisor.Recommend(gtx1080);
                    Require(gtx1080.IsLegacyWarningGpu && gtx1080.WarningMessage.Contains("GTX 10-series"),"GTX 1080 Ti must show legacy warning.");
                    Require(!rec1080.Presets[0].RayTracing && rec1080.Presets[0].Advanced["LARP_ALLOW_NO_RT"]=="1" && rec1080.Presets[0].Upscaler=="fsr","GTX 1080 Ti preset must disable RT and use FSR.");

                    var rx7900=LiveleekHardware.HardwareAdvisor.Classify("AMD Radeon RX 7900 XTX",24576,true,0,"AMD Ryzen 7 7800X3D",16,32,2560,1440,144,true);
                    var rec7900=LiveleekHardware.HardwareAdvisor.Recommend(rx7900);
                    Require(rec7900.Presets[0].Upscaler=="fsr" && !rec7900.Presets[0].Advanced.ContainsKey("LARP_RT_OMM_REPLACE"),"AMD RX 7900 XTX must use FSR and omit NVIDIA OMM.");

                    // Round-trip installer JSON serialization -> Launcher JsonCodec Profile deserialization.
                    var sampleSel=new LiveleekHardware.WizardSelection { Preset=rec5070.Presets[0], FrameGen=rec5070.FrameGenChoices.First(f=>f.Recommended), EnableRayReconstruction=true, RefreshHz="170", MaxFpsLimit="Off" };
                    string sampleJson=LiveleekHardware.HardwareAdvisor.SerializeProfileJson(sampleSel,rtx5070,@"F:\GTA 6");
                    var parsedProfile=new JsonCodec().Deserialize<Profile>(sampleJson);
                    Require(parsedProfile!=null && parsedProfile.Game==@"F:\GTA 6" && parsedProfile.Upscaler=="dlss" && parsedProfile.Advanced["LARP_SHADER_D2"]=="1","Wizard profile JSON round-trip failed.");

                    Require(!host.Visible,"The WinForms logic host became visible.");
                    bool rejected=false;
                    try { Dispatch(new {kind="click",id}); } catch(InvalidOperationException) { rejected=true; }
                    Require(rejected,"A stale control ID was accepted.");
                }
                File.WriteAllText(report,"PASS: mods (layouts, install, update, profiles, share codes, refusals), hidden C# bridge, settings persistence, settings tabs, page schemas, hardware wizard tiers, JSON round-trip, and stale-control rejection.");
            } finally { Directory.Delete(root,true); }
        }
    }
}
