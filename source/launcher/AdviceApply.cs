using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text.Json;
using System.Windows.Forms;
using LiveleekHardware;

namespace Liveleek {
    /// A run of the benchmark with what its advice was worked out from.
    internal sealed class AdviceRun {
        /// The PC the advice goes by. The tests put made-up ones here.
        internal static Func<HardwareSnapshot> Hardware=()=>HardwareAdvisor.DetectLocal();

        internal Profile Used;
        internal BenchmarkRun.Result Result;
        /// The game's own settings files when the run was started.
        internal string Game="";
        /// Null when it could not be worked out: the result is shown all the same.
        internal Advice Advice;

        internal static AdviceRun From(AdviceCase used,BenchmarkRun.Result result) {
            var run=new AdviceRun { Used=used.Used, Game=used.Game, Result=result };
            if(result.crashed) return run;
            try {
                used.Result=result;
                used.Pc=AdvicePc.From(Hardware(),used.Primary);
                run.Advice=Advice.Make(used);
            } catch(Exception) { /* whatever it is, the result comes first */ }
            return run;
        }
        internal bool Usable { get { return Advice!=null && Advice.Usable; } }
    }

    /// Two runs side by side: before and after settings were changed.
    internal static class AdviceCompare {
        internal sealed class Row { public string name { get; set; } public string before { get; set; } public string after { get; set; } public string change { get; set; } }
        internal sealed class View { public string said { get; set; } public string note { get; set; } public List<Row> rows { get; set; }=new List<Row>(); public List<Change> changes { get; set; } }
        internal sealed class Change { public string setting { get; set; } public string now { get; set; } public string then { get; set; } }

        static string N(double? v,string form="0.0") { return v==null ? "not measured" : v.Value.ToString(form,CultureInfo.InvariantCulture); }
        static string Signed(double share) { double p=Math.Round(share*100); return (p>0 ? "+" : p<0 ? "−" : "")+Math.Abs(p).ToString("0",CultureInfo.InvariantCulture)+" %"; }

        /// `changes`: what was changed between the two; `others`: whether that was not all.
        internal static View Make(BenchmarkRun.Result before,BenchmarkRun.Result after,List<Change> changes,bool others) {
            var view=new View { changes=changes };
            if(before.saveId!=after.saveId) { view.said="These two runs were flown from different saves, so they are not compared."; return view; }
            Func<BenchmarkRun.Result,List<BenchmarkRun.Zone>> good=r=>r.provisional ? new List<BenchmarkRun.Zone>() : r.zones.Where(z=>z.completed && z.fps!=null && z.frames>=Advice.Bound("minZoneFrames") && !String.IsNullOrWhiteSpace(z.name)).GroupBy(z=>z.name).Select(g=>g.First()).ToList();
            var now=good(after).ToDictionary(z=>z.name);
            // Only the parts both runs measured: a run that was stopped early has not seen the slow ones.
            var both=good(before).Where(z=>now.ContainsKey(z.name)).Select(z=>(Was:z,Is:now[z.name])).ToList();
            if(both.Count==0) { view.said="This run has no figures to compare with the run before."; return view; }
            // The words go by the figures beside them: one measure for both. New pictures if both runs counted
            // them in every part: a run whose world stood still for longer would look faster than it was.
            bool counted=both.All(x=>x.Was.moving!=null && x.Is.moving!=null);
            Func<BenchmarkRun.Zone,double> pace=z=>counted ? z.moving.Value : z.fps.Value;
            double was=both.Average(x=>pace(x.Was)), made=both.Average(x=>pace(x.Is)), change=made/was-1, spread=Advice.Bound("repeatSpread"), clear=Advice.Bound("clearDifference");
            Func<int,string> parts=way=>String.Join(", ",both.Where(x=>way*(pace(x.Is)/pace(x.Was)-1)>=clear).Select(x=>x.Was.name));
            string figures=N(was)+" frames a second before, "+N(made)+" now";
            view.said=parts(1).Length>0 && parts(-1).Length>0 ? "Mixed: faster in "+parts(1)+", slower in "+parts(-1)+". On average "+figures+"."
                : Math.Abs(change)<spread ? "No clear difference in speed: "+figures+". Two runs with the same settings can differ by this much."
                : Math.Abs(change)<clear ? (change>0 ? "A little faster: " : "A little slower: ")+figures+". That may be chance."
                : change>0 ? "Faster: "+figures+"." : "Slower: "+figures+".";
            double? worstWas=both.Max(x=>x.Was.worst), worstIs=both.Max(x=>x.Is.worst); double bound=Advice.Bound("longFrameMs");
            if(worstWas>=bound && worstIs<bound) view.said+=" The long freezes did not come back in this run.";
            else if(worstWas<bound && worstIs>=bound) view.said+=" It froze for "+Advice.Seconds(worstIs.Value)+", which the run before did not.";
            bool all=both.Count>=Math.Max(before.zones.Count,after.zones.Count);
            view.rows.Add(new Row { name=all ? "All parts" : "Average of these parts", before=N(was), after=N(made), change=Signed(made/was-1) });
            foreach(var x in both) view.rows.Add(new Row { name=x.Was.name, before=N(pace(x.Was)), after=N(pace(x.Is)), change=Signed(pace(x.Is)/pace(x.Was)-1) });
            view.rows.Add(new Row { name="Longest frame", before=worstWas==null ? N(null) : Advice.Seconds(worstWas.Value), after=worstIs==null ? N(null) : Advice.Seconds(worstIs.Value), change="" });
            var notes=new List<string>();
            if(counted && both.Any(x=>x.Was.fps-x.Was.moving>=0.5 || x.Is.fps-x.Is.moving>=0.5)) notes.Add("Moments in which the game's world stood still are not counted as frames here, so these figures can be lower than the frame rate shown for a run.");
            if(!all) notes.Add("Only the parts that both runs measured are compared.");
            if(others) notes.Add("Other settings were changed between the two runs too.");
            if(before.version!=after.version) notes.Add("The two runs were made with different versions of the game's runtime.");
            view.note=String.Join(" ",notes);
            return view;
        }
    }

    internal sealed partial class Install {
        /// The profile as it was before the last suggestions were applied to it.
        internal string BeforeAdvice { get { return Saved+".before-advice"; } }
        /// Which suggestions are in use, for Undo after the launcher was closed: only the settings they
        /// changed, so that what was changed later stays.
        internal string AdviceInUse { get { return Path.Combine(Root,"liveleek-advice.json"); } }
    }

    // What the player does with the advice. Nothing in the profile changes without a click here.
    internal sealed partial class Launcher {
        /// The last run, the one it is compared with, and what was applied since, newest last.
        AdviceRun adviceNow, adviceBefore;
        sealed class AdviceDone { public string Run { get; set; } public List<AdviceChange> Changes { get; set; } }
        readonly List<AdviceDone> adviceDone=new List<AdviceDone>();
        /// What was applied between adviceBefore and the run after it.
        List<AdviceChange> adviceBetween=new List<AdviceChange>();
        /// Written after each change, never fatal: without it Undo is there only until the launcher closes.
        void AdviceRemember() {
            try {
                if(adviceDone.Count==0) File.Delete(install.AdviceInUse);
                else Install.Write(install.AdviceInUse,JsonSerializer.Serialize(adviceDone.TakeLast(10)));
            } catch(IOException) { } catch(UnauthorizedAccessException) { }
        }
        /// At the start. An entry with a setting this version does not know is left out whole.
        void AdviceRecall() {
            try {
                if(!File.Exists(install.AdviceInUse)) return;
                foreach(var done in JsonSerializer.Deserialize<List<AdviceDone>>(File.ReadAllText(install.AdviceInUse)) ?? new List<AdviceDone>()) try {
                    if(done?.Changes==null || done.Changes.Count==0 || done.Changes.Any(c=>c?.Key==null)) continue;
                    var trial=CopyOf(profile); foreach(var c in done.Changes) AdviceChange.Set(trial,c.Key,c.From);
                    adviceDone.Add(done);
                } catch(ArgumentException) { } catch(InvalidCastException) { }
            } catch(IOException) { } catch(UnauthorizedAccessException) { } catch(JsonException) { }
        }
        /// What Undo would put back, of the suggestions used last; null when nothing of them is in use.
        List<AdviceCompare.Change> AdviceStill() {
            if(adviceDone.Count==0) return null;
            var still=adviceDone[adviceDone.Count-1].Changes.Where(c=>AdviceChange.Get(profile,c.Key)==c.To).ToList();
            return still.Count==0 ? null : AsShown(still);
        }
        /// The tests stop here, between the file and the check of it.
        internal static Action AdviceSaved=()=>{};

        static Profile CopyOf(Profile p) {
            var codec=new JsonCodec(); var copy=codec.Deserialize<Profile>(codec.Serialize(p));
            copy.Advanced=new Dictionary<string,string>(copy.Advanced ?? new Dictionary<string,string>(),StringComparer.OrdinalIgnoreCase);
            return copy;
        }
        // The page asks twice a second: the files are read again only when they have changed.
        string gameStamp, gamePrint="";
        /// What the game's own settings files say, as one text: settings.ini (the Game page and the F10
        /// menu), menu_style.ini (start options of the F10 menu) and the game's settings.xml. They can
        /// change a run's figures as the profile can. A value of "default" counts as none.
        string GamePrint() {
            try {
                string ini=install.SettingsFile(profile), folder=Path.GetDirectoryName(ini);
                var files=new[]{ ini, Path.Combine(folder,"menu_style.ini"), Path.Combine(folder,"storage","settings","settings.xml") }.Select(f=>new FileInfo(f)).ToList();
                string stamp=String.Join("|",files.Select(f=>f.FullName+(f.Exists ? "*"+f.Length+"*"+f.LastWriteTimeUtc.Ticks : "")));
                if(stamp==gameStamp) return gamePrint;
                Func<FileInfo,IEnumerable<string>> lines=f=>f.Extension==".xml" ? new[]{ File.ReadAllText(f.FullName) }
                    : Install.ReadIni(f.FullName).Where(v=>v.Value.Length>0 && !v.Value.Equals("default",StringComparison.OrdinalIgnoreCase)).Select(v=>f.Name+" "+v.Key.ToLowerInvariant()+"="+v.Value).OrderBy(v=>v,StringComparer.Ordinal);
                string all=String.Join("\n",files.Where(f=>f.Exists).SelectMany(lines));
                gamePrint=all.Length==0 ? "" : Advice.Hash(all); gameStamp=stamp;
            } catch(IOException) { } catch(UnauthorizedAccessException) { } catch(System.Xml.XmlException) { }
            return gamePrint;
        }
        /// What the run is about to be started with, taken before it starts: the profile may be
        /// changed while it runs.
        AdviceCase AdviceStart() {
            var used=new AdviceCase { Used=CopyOf(profile), Game=GamePrint() };
            var screen=Screen.AllScreens.FirstOrDefault(s=>s.DeviceName==profile.Monitor);
            used.Primary=screen==null || screen.Primary;
            Func<string,string,bool> there=(folder,file)=>{ try { return File.Exists(Path.Combine(install.Full(folder),file)); } catch(ArgumentException) { return false; } };
            used.DlssGeneration=there(profile.Dlss,"nvngx_dlssg.dll");
            used.FsrGeneration=there(profile.Fsr,"amd_fidelityfx_loader_dx12.dll") && there(profile.Fsr,"amd_fidelityfx_framegeneration_dx12.dll") || there(profile.Fsr,"amd_fidelityfx_dx12.dll");
            try { string detail; if(Install.ReadIni(install.SettingsFile(profile)).TryGetValue("texture_detail",out detail)) used.TextureDetail=detail; }
            catch(IOException) { } catch(UnauthorizedAccessException) { } catch(System.Xml.XmlException) { }
            return used;
        }
        /// A run made after settings were applied is compared with the one they were advised for;
        /// if that second run came to nothing, or was flown from another save, the next one still is.
        void AdviceStarted() {
            if(adviceNow!=null && adviceNow.Usable && !(AdviceAside && adviceDone.All(d=>d.Run!=adviceNow.Result.id))) {
                adviceBetween=adviceDone.Where(d=>d.Run==adviceNow.Result.id).SelectMany(d=>d.Changes).ToList();
                adviceBefore=adviceBetween.Count>0 ? adviceNow : null;
            }
            adviceNow=null;
        }

        /// The last run says nothing about the one before: they were flown from different saves.
        bool AdviceAside { get { return adviceBefore!=null && adviceNow!=null && adviceNow.Result.saveId!=adviceBefore.Result.saveId; } }

        /// The last run ended in a crash: whatever parts it measured, its window is the report's.
        void AdviceNone() { benchmarkResult.crashed=true; if(adviceNow!=null) adviceNow.Advice=null; }
        /// Settings shows the profile in boxes of its own; with the result over that page they are drawn
        /// anew. Not over text that is typed and not saved.
        void AdviceShown() {
            if(page!="Settings" || Unsaved(main)) return;
            string said=message.Text; ShowPage(page); message.Text=said;
        }
        static bool Unsaved(Control at) { return at is TextBox box && box.Tag is string saved && box.Text.Replace("\r\n","\n")!=saved.Replace("\r\n","\n") || at.Controls.Cast<Control>().Any(Unsaved); }

        /// The run the page's request is about, if its advice still fits the profile.
        Advice AdviceFor(JsonElement request) {
            if(Running || benchmark!=null) throw new InvalidOperationException("Close the game first.");
            if(adviceNow==null || adviceNow.Advice==null || adviceNow.Result.id!=request.GetProperty("id").GetString()) throw new InvalidOperationException("Those suggestions belong to an earlier run. Nothing was changed.");
            return adviceNow.Advice;
        }
        const string AdviceStale="Your settings have changed since this run, so its suggestions no longer fit.";
        void AdviceUse(JsonElement request) {
            Apply(()=> {
                var advice=AdviceFor(request);
                var ticked=request.GetProperty("ticked").EnumerateArray().Select(x=>x.GetString()).Distinct().ToList();
                var chosen=advice.Items.Where(i=>ticked.Contains(i.id)).ToList();
                if(chosen.Count==0) throw new InvalidOperationException("Tick at least one suggestion first.");
                if(chosen.Count!=ticked.Count) throw new InvalidOperationException("One of those suggestions is not there any more. Nothing was changed.");
                if(Advice.PrintOf(profile,GamePrint())!=advice.Print) throw new InvalidOperationException(AdviceStale+" Nothing was changed.");
                var changes=chosen.SelectMany(i=>i.Changes).GroupBy(c=>c.Key).Select(g=>g.First()).ToList();
                AdviceWrite(changes.Select(c=>(c.Key,c.To)).ToList(),true);
                adviceDone.Add(new AdviceDone { Run=adviceNow.Result.id, Changes=changes }); AdviceRemember();
                if(ui.AdviceKept!=null && ui.AdviceKept.Remove(advice.Key)) ui.Save(install);
                message.Text=(chosen.Count==1 ? "The suggested setting is saved." : chosen.Count+" suggested settings are saved.")+" They count from the next start of the game.";
            });
        }
        void AdviceUndo() {
            Apply(()=> {
                if(Running || benchmark!=null) throw new InvalidOperationException("Close the game first.");
                if(adviceDone.Count==0) throw new InvalidOperationException("There is nothing to undo.");
                var last=adviceDone[adviceDone.Count-1];
                // What the player has set anew since then stays.
                var back=last.Changes.Where(c=>AdviceChange.Get(profile,c.Key)==c.To).ToList();
                if(back.Count>0) AdviceWrite(back.Select(c=>(c.Key,c.From)).ToList(),false);
                adviceDone.RemoveAt(adviceDone.Count-1); AdviceRemember();
                // Undone before a second run measured it: there is no "after" any more.
                if(adviceBefore!=null && adviceBefore.Result.id==last.Run && (adviceNow==null || !adviceNow.Usable || AdviceAside)) adviceBefore=null;
                message.Text=back.Count==0 ? "Nothing to undo: you have changed those settings yourself since." : back.Count<last.Changes.Count ? "Undone, but for what you have changed yourself since." : "Your settings are as they were before.";
            });
            // Pressed beside a crash report: the footer is behind it.
            if(crash!=null) CrashNote(message.Text,applyFailed);
        }
        /// One safe step: the profile file is copied, a changed copy of the profile takes its place
        /// whole, is read back, and only then counts here too. Anything that fails leaves both as
        /// they were.
        /// `apply`: suggestions, not their undoing. That has a copy of its own, only until it is done:
        /// the one from before the suggestions stays what its name says.
        void AdviceWrite(List<(string Key,string Value)> values,bool apply) {
            using(install.Alone(true)) AdviceWriteAlone(values,apply);
        }
        void AdviceWriteAlone(List<(string Key,string Value)> values,bool apply) {
            install.Unchanged(profile);
            var next=CopyOf(profile);
            foreach(var v in values) AdviceChange.Set(next,v.Key,v.Value);
            string failure=apply && install.Check(profile)==null ? install.Check(next) : null;
            if(failure!=null) throw new InvalidOperationException("Nothing was changed. With these settings the game would not start: "+failure);
            string was=File.Exists(install.Saved) ? File.ReadAllText(install.Saved) : null, copy=apply ? install.BeforeAdvice : install.Saved+".before-undo";
            try {
                if(was!=null) Install.Write(copy,was);
                install.Save(next);
                AdviceSaved();
                if(File.ReadAllText(install.Saved)!=new JsonCodec().Serialize(next)) throw new IOException("the file does not hold what was written");
            } catch(Exception error) {
                string now=null;
                try {
                    if(File.Exists(install.Saved)) now=File.ReadAllText(install.Saved);
                    if(now!=was) install.PutBack(was);
                } catch(Exception again) when(again is IOException || again is UnauthorizedAccessException) {
                    throw new IOException("The settings could not be saved ("+error.Message.TrimEnd('.')+"), and the old file could not be put back. It is kept as "+Path.GetFileName(copy)+".",error);
                }
                throw new IOException("Nothing was changed: the settings could not be saved ("+error.Message.TrimEnd('.')+").",error);
            }
            foreach(var v in values) AdviceChange.Set(profile,v.Key,v.Value);
            if(!apply) try { File.Delete(copy); } catch(IOException) { } catch(UnauthorizedAccessException) { }
        }
        void AdviceKeep(JsonElement request) {
            Apply(()=> {
                string key=AdviceFor(request).Key;
                ui.AdviceKept=(ui.AdviceKept ?? new List<string>()).Where(k=>k!=key).Append(key).TakeLast(40).ToList();
                ui.Save(install);
                message.Text="Your settings stay as they are.";
            });
        }

        static List<AdviceCompare.Change> AsShown(IEnumerable<AdviceChange> changes) {
            return changes.Select(c=>new AdviceCompare.Change { setting=c.Setting, now=c.Shown(c.From), then=c.Shown(c.To) }).ToList();
        }
        object AdviceView() {
            if(benchmarkResult==null || adviceNow==null) return null;
            var a=adviceNow.Advice;
            var last=adviceDone.Count==0 ? null : adviceDone[adviceDone.Count-1];
            bool here=last!=null && last.Run==adviceNow.Result.id;
            // Undo belongs to this run or to the one it is compared with, not to every later one.
            if(!here && (adviceBefore==null || last!=null && last.Run!=adviceBefore.Result.id)) last=null;
            // After a crash nothing is advised. What was applied before that run can still be undone.
            if(benchmarkResult.crashed) return last==null ? null : (object)new { id=adviceNow.Result.id, usable=false, limit="crashed", said="This run had the suggested settings below. If you think they are the reason, you can put back what you had.", figures="", note="", pc="",
                optional=false, items=new List<AdviceItem>(), state="crashed", kept=false, applied=AsShown(last.Changes) };
            return new {
                id=adviceNow.Result.id, usable=a!=null && a.Usable, limit=a?.Limit, said=a==null ? "The advice for this run could not be worked out." : a.Said, figures=a?.Figures, note=a?.Note, pc=a!=null && a.Usable ? a.PcLine : "",
                optional=a!=null && a.Optional, items=a==null ? new List<AdviceItem>() : a.Items,
                // offer, applied, or stale: the profile is not the one the run was made with.
                state=here ? "applied" : a!=null && a.Items.Count>0 && Advice.PrintOf(profile,GamePrint())!=a.Print ? "stale" : "offer",
                kept=a!=null && a.Items.Count>0 && ui.AdviceKept!=null && ui.AdviceKept.Contains(a.Key),
                applied=last==null ? null : AsShown(last.Changes)
            };
        }
        object CompareView() {
            if(benchmarkResult==null || benchmarkResult.crashed || adviceNow==null || adviceBefore==null) return null;
            var expected=CopyOf(adviceBefore.Used);
            foreach(var c in adviceBetween) AdviceChange.Set(expected,c.Key,c.To);
            return AdviceCompare.Make(adviceBefore.Result,adviceNow.Result,AsShown(adviceBetween),Advice.PrintOf(expected,adviceBefore.Game)!=Advice.PrintOf(adviceNow.Used,adviceNow.Game));
        }
        /// For the preview pictures: a run made with the profile as it is, and the one before it.
        internal void ShowAdvice(AdviceCase used,BenchmarkRun.Result result) {
            used.Used=CopyOf(profile); used.Game=GamePrint(); AdviceStarted(); ShowBenchmark(null,result); adviceNow=AdviceRun.From(used,result);
        }
    }
}
