using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text.Json;

namespace Liveleek {
    // Measurement only (1.3.58). Nothing here runs in ordinary use.
    //   --bench <file>            times each page's build, snapshot and JSON in the hidden logic host
    //   LIVELEEK_BENCH=<file>     the web window times its own start and three rounds of page
    //                             switches, writes the numbers to that file and closes
    // The numbers for 1.3.57's launcher and for this one are in the release notes of the overhaul.
    internal static class Bench {
        static readonly string Target=Environment.GetEnvironmentVariable("LIVELEEK_BENCH");
        static readonly Dictionary<string,double> Marks=new Dictionary<string,double>();
        static readonly DateTime Started=Process.GetCurrentProcess().StartTime.ToUniversalTime();
        internal static bool On => !String.IsNullOrEmpty(Target);
        internal static void Mark(string name) {
            if(On && !Marks.ContainsKey(name)) Marks[name]=(DateTime.UtcNow-Started).TotalMilliseconds;
        }
        internal static bool Handle(JsonElement message,Func<object> window,Action close) {
            if(!On || !message.TryGetProperty("kind",out var kind) || kind.GetString()!="bench") return false;
            double epoch=(Started-new DateTime(1970,1,1,0,0,0,DateTimeKind.Utc)).TotalMilliseconds;
            File.WriteAllText(Target,JsonSerializer.Serialize(new { processStartEpochMs=epoch, marks=Marks, page=message, window=window() }));
            close();
            return true;
        }
        /// The page's part: it reports its first render, then switches through every page three times.
        internal const string PageScript="""
            (()=>{
              const list=['Settings','Setup','Files','Activity','Updates','Mods','Play'];
              const out={nav:{},nodes:{}}; let step=-1,t0=0,started=false;
              const next=()=>{ step++; if(step>=list.length*3){ window.external.sendMessage(JSON.stringify({kind:'bench',...out})); return; }
                t0=performance.now(); LL.request('navigate',{page:list[step%list.length]}); };
              LL.afterRender=()=>{
                const s=LL.state(); if(!s) return;
                if(!started){ started=true; out.firstRender=performance.now(); out.timeOrigin=performance.timeOrigin; setTimeout(next,0); return; }
                const want=list[step%list.length];
                if(step>=0 && s.page===want && !LL.busy() && t0){ (out.nav[want]??=[]).push(performance.now()-t0); out.nodes[want]=document.querySelector('#screen').querySelectorAll('*').length; t0=0; setTimeout(next,0); }
              };
            })();
            """;
        /// Times the C# side of a page switch for every page, three rounds, in a scratch install.
        internal static void Dispatch(string report) {
            string root=Path.Combine(Path.GetTempPath(),"liveleek-bench-"+Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(root);
            try {
                var install=new Install(root);
                Install.Write(Path.Combine(root,"mods","catalog","mods.json"),"{\"mods\":[]}");
                var lines=new List<string>();
                using(var host=new Launcher(install,new Profile(),"Bench",true)) {
                    foreach(string page in Launcher.Pages.Concat(Launcher.Pages).Concat(Launcher.Pages)) {
                        var watch=Stopwatch.StartNew();
                        object state=host.WebDispatch(JsonSerializer.SerializeToElement(new { kind="navigate", page }));
                        double navigate=watch.Elapsed.TotalMilliseconds; watch.Restart();
                        state=host.WebDispatch(JsonSerializer.SerializeToElement(new { kind="poll" }));
                        double poll=watch.Elapsed.TotalMilliseconds; watch.Restart();
                        string json=JsonSerializer.Serialize(state);
                        double serialize=watch.Elapsed.TotalMilliseconds;
                        lines.Add(String.Format(System.Globalization.CultureInfo.InvariantCulture,
                            "{0,-9} build {1,7:0.0} ms  snapshot {2,6:0.0} ms  json {3,5:0.0} ms  {4,7} bytes  {5} controls, {6} with a window",
                            page,navigate-poll,poll,serialize,json.Length,host.ControlCount(false),host.ControlCount(true)));
                    }
                }
                File.WriteAllLines(report,lines);
            } finally { Directory.Delete(root,true); }
        }
    }
}
