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
                var install=new Install(root);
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
                    Require(!host.Visible,"The WinForms logic host became visible.");
                    bool rejected=false;
                    try { Dispatch(new {kind="click",id}); } catch(InvalidOperationException) { rejected=true; }
                    Require(rejected,"A stale control ID was accepted.");
                }
                File.WriteAllText(report,"PASS: hidden C# bridge, settings persistence, settings tabs, page schemas and stale-control rejection. No game or hardware commands were run.");
            } finally { Directory.Delete(root,true); }
        }
    }
}
