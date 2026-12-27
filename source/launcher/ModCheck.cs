using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;
using System.Threading;

namespace Liveleek {
    /// What the mods of a profile need of each other and how they get along: by their files
    /// (ModLayout.FindNeeds) and by their authors' words (ModNeeds). A need of the files is met in
    /// any case; one of the words is met too, but never stops an install, and the player may say
    /// that it is not needed. Warnings never stop anything, and without evidence there is none.
    internal sealed partial class ModManager {
        /// A mod as these checks see it: in a profile, in a code, or only looked at.
        sealed class Held {
            internal string Id, Name, Version; internal LibraryMod Lib; internal bool On;
            /// A program beside the game. What its page says is needed is shown, and not brought along.
            internal bool Tool;
            internal List<string> NotNeeded=new List<string>(), Asked=new List<string>();
        }
        sealed class Need { internal string Id, Least, Words; internal bool File; }
        /// A need, and how the profile stands with it.
        sealed class Want {
            internal string Target, Label, Least, Words, Have;
            /// "on", "old" (on, but below Least), "off" or "missing".
            internal string State;
            internal bool File, Declined;
            internal List<string> Ids=new List<string>();
        }
        sealed class Warn { internal string Kind, Text, Fix; }

        Held Hold(ProfileMod x) {
            var lib=Store.Library(x.Id,x.Version);
            return new Held { Id=x.Id, Name=x.Name, Version=x.Version, Lib=lib, On=x.Enabled, Tool=ModInstallKind.IsTool(lib!=null ? lib.InstallKind : x.InstallKind), NotNeeded=x.NotNeeded??new List<string>(), Asked=x.Asked??new List<string>() };
        }
        List<Held> Hold(ModProfile p) { return p==null ? new List<Held>() : p.Mods.Select(Hold).ToList(); }
        /// One that is not in a profile yet: its files are known only if this PC has that version.
        Held Look(string id,string version,string kind) {
            var lib=String.IsNullOrEmpty(version) ? null : Store.Library(id,version);
            return new Held { Id=id, Name=NameOf(id), Version=version, Lib=lib, On=true, Tool=ModInstallKind.IsTool(String.IsNullOrEmpty(kind) || kind==ModInstallKind.Auto ? lib?.InstallKind ?? ClassOf(id) : kind) };
        }
        string ClassOf(string id) { var mod=Catalog.Find(id); return mod==null ? null : ModClassifier.Classify(mod,Catalog.Recipe(id),Catalog.CachedReleases(mod)).Kind; }

        // Whether a mod is a program, by its recipe or its page: asked for every need, so it is kept while the list is the same.
        readonly Dictionary<string,(int Stamp,List<ModRelease> Of,bool Is)> programs=new Dictionary<string,(int,List<ModRelease>,bool)>(StringComparer.Ordinal);
        bool Program(string id) {
            var mod=Catalog.Find(id); if(mod==null) return false;
            int stamp=Catalog.Stamp; var of=Catalog.CachedReleases(mod);
            lock(programs) if(programs.TryGetValue(id,out var known) && known.Stamp==stamp && known.Of==of) return known.Is;
            bool tool=ModInstallKind.IsTool(ClassOf(id)); lock(programs) programs[id]=(stamp,of,tool); return tool;
        }

        /// The needs an author's words name now; those written down before, while the list has no page to read.
        List<ModSaid> Words(Held x) {
            var said=Catalog.Said(x.Id).Where(s=>s.Kind=="need").ToList(); var mod=Catalog.Find(x.Id);
            if(mod==null || mod.Body.Length==0) said.AddRange(x.Asked.Where(a=>said.All(s=>s.Id!=a)).Select(a=>new ModSaid { Id=a, Kind="need" }).ToList());
            return said;
        }
        List<Need> NeedsOf(Held x) {
            var list=new List<Need>();
            if(x.Lib!=null) {
                foreach(string id in x.Lib.Needs) list.Add(new Need { Id=id, File=true });
                // A page of Kerosene's menu gets its ViceHook with Kerosene (as in ModStore.Make).
                if(x.Lib.WantsViceHook && !x.Lib.Needs.Contains(ModLayout.Kerosene)) list.Add(new Need { Id=ModNeeds.ViceHook, File=true });
            }
            foreach(var said in Words(x)) {
                var have=list.FirstOrDefault(n=>n.Id==said.Id);
                // A sentence brings no program, which Play might then start: that one is only offered.
                if(have==null) { if(x.Tool || Program(said.Id)) continue; list.Add(have=new Need { Id=said.Id }); }
                have.Least=said.Least; have.Words=said.Words;
            }
            // Kerosene has a ViceHook of its own: a mod that asks for both needs no VISE for it.
            if(list.Any(n=>n.Id==ModLayout.Kerosene && (n.File || !x.NotNeeded.Contains(n.Id)))) list.RemoveAll(n=>n.Id==ModNeeds.ViceHook);
            return list;
        }
        static bool Ships(Held x,string file) { return x.Lib!=null && x.Lib.Files.Any(f=>f.Equals(file,StringComparison.OrdinalIgnoreCase) || f.EndsWith("/"+file,StringComparison.OrdinalIgnoreCase)); }
        static bool Gives(Held x,Need need) {
            if(x.Id==need.Id) return true;
            if(need.Id==ModLayout.Kerosene) return x.Lib!=null && !x.Lib.Needs.Contains(ModLayout.Kerosene) && x.Lib.Files.Any(ModLayout.IsKerosene);
            if(need.Id==ModNeeds.ViceHook) return x.Id==ModLayout.Vise || (need.File ? x.Lib!=null && x.Lib.Files.Any(f=>f.Equals("mods/ViceHook.dll",StringComparison.OrdinalIgnoreCase)) : Ships(x,"ViceHook.dll"));
            return need.Id==ModLayout.Vise && !need.File && Ships(x,"vise_core.dll");
        }
        /// Below `least`, as far as the version's name tells: "main" or a commit is not called old.
        internal static bool Older(string version,string least) {
            var have=Regex.Match(version??"",@"\d+(?:\.\d+)+"); return have.Success && !String.IsNullOrEmpty(least) && Compare(have.Value,least)<0;
        }
        /// The needs of `x` among `all`, one for each mod that meets them or would.
        List<Want> Wants(Held x,List<Held> all) {
            var list=new List<Want>();
            foreach(var need in NeedsOf(x)) {
                if(Gives(x,need)) continue; // it brings its own
                var by=all.Where(h=>h.On && h!=x && Gives(h,need)).OrderByDescending(h=>h.Id==need.Id).ThenByDescending(h=>h.Id==ModLayout.Vise).FirstOrDefault();
                string target=by!=null ? by.Id : need.Id==ModNeeds.ViceHook ? ModLayout.Vise : need.Id;
                var want=list.FirstOrDefault(w=>w.Target==target);
                if(want==null) list.Add(want=new Want { Target=target, Declined=true, State=by!=null ? "on" : all.Any(h=>h!=x && h.Id==target) ? "off" : "missing", Have=by?.Version });
                // "ViceHook 0.31 or newer" says nothing about the version of VISE, which stands in for it.
                if(by!=null && by.Id==need.Id && Older(by.Version,need.Least)) want.State="old";
                want.Ids.Add(need.Id); want.File|=need.File; want.Words??=need.Words; if(need.Id==target) want.Least=need.Least;
                want.Declined&=!need.File && x.NotNeeded.Contains(need.Id);
            }
            foreach(var want in list) want.Label=want.Ids.Contains(want.Target) || !want.Ids.Contains(ModNeeds.ViceHook) ? NameOf(want.Target) : "ViceHook (it comes with "+NameOf(want.Target)+")";
            return list;
        }
        static bool Open(Want want) { return !want.Declined && (want.State=="off" || want.State=="missing"); }
        /// What installing or turning on `first` brings along: turned on (true) or installed. `all` becomes the profile as it is then.
        List<(Held Mod,bool Was)> Along(IEnumerable<Held> first,List<Held> all) {
            var found=new List<(Held,bool)>(); var next=new Queue<Held>(first.Where(x=>x.On));
            while(next.Count>0) foreach(var want in Wants(next.Dequeue(),all).Where(Open)) {
                var have=all.FirstOrDefault(h=>h.Id==want.Target); bool was=have!=null;
                if(have==null) all.Add(have=Look(want.Target,Catalog.Find(want.Target)?.Latest,null)); else if(have.On) continue;
                have.On=true; found.Add((have,was)); next.Enqueue(have);
            }
            return found;
        }
        /// Which mods that are on need `id`, and have nothing else for it.
        static bool Only(Held giver,Held x,Need need,List<Held> all) { return x!=giver && (need.File || !x.NotNeeded.Contains(need.Id)) && Gives(giver,need) && !all.Any(h=>h!=giver && h.On && Gives(h,need)); }

        // ---- Bringing them --------------------------------------------------------------------

        void Note(string text) { if(!String.IsNullOrEmpty(text)) after=after==null ? text : after+" "+text; }
        static string These(IEnumerable<string> names) { var all=names.Distinct().ToList(); return all.Count<2 ? String.Concat(all) : String.Join(", ",all.Take(all.Count-1))+" and "+all.Last(); }
        /// Installs or turns on what the profile's mods need, and what that needs. The files' needs of
        /// every mod; the words' needs of `of` only (null: of all), so that installing one mod does not
        /// change what the player made of the others. Of all, one that is off stays off: the player turned
        /// it off, and My mods asks.
        void Needs(string profile,CancellationToken stop,IEnumerable<string> of=null) {
            var scope=of==null ? null : new HashSet<string>(of,StringComparer.Ordinal);
            // What the words brought, and what was asked for in vain because of them.
            var brought=new HashSet<string>(StringComparer.Ordinal); var vain=new HashSet<string>(StringComparer.Ordinal);
            Remember(profile);
            Func<string,List<string>,bool,bool> bring=(id,who,words)=>{
                string why=", because "+These(who)+(who.Distinct().Count()==1 ? " needs it." : " need it.");
                if(Store.Profile(profile).Find(id)!=null) {
                    Store.Change(profile,p=>p.Find(id).Enabled=true); Note(NameOf(id)+" was turned on"+why);
                } else {
                    LibraryMod mod;
                    try { mod=Get(id,null,stop,null,profile); }
                    catch(Exception e) when(ModCatalog.Ordinary(e) && !(e is OperationCanceledException)) {
                        if(!words) throw new InvalidDataException(String.Join(", ",who)+" needs "+NameOf(id)+", which could not be installed. "+e.Message);
                        vain.Add(id); Note(These(who)+(who.Distinct().Count()==1 ? " is" : " are")+" in the profile, but its page asks for "+NameOf(id)+", which could not be installed. "+e.Message); return false;
                    }
                    Store.Change(profile,p=>Put(p,mod,true,Laid(mod,null))); Note(mod.Name+" was installed too"+why);
                }
                scope?.Add(id); if(words) brought.Add(NameOf(id)); return true;
            };
            for(int round=0;round<100;round++) {
                var all=Hold(Store.Profile(profile));
                var words=all.Where(x=>x.On && (scope==null || scope.Contains(x.Id))).SelectMany(x=>Wants(x,all).Where(w=>!w.File && Open(w) && !(scope==null && w.State=="off") && !vain.Contains(w.Target)).Select(w=>(By:x,What:w))).ToList();
                Func<Func<Want,bool>,bool> next=fits=>{
                    var one=words.FirstOrDefault(w=>fits(w.What)); if(one.What==null) return false;
                    bring(one.What.Target,words.Where(w=>w.What.Target==one.What.Target).Select(w=>w.By.Name).ToList(),true); return true;
                };
                // The mods that are named first, then what the files ask for: Kerosene, say, brings the
                // ViceHook for which VISE would come otherwise.
                if(next(w=>w.Ids.Contains(w.Target))) continue;
                bool more=false;
                foreach(var need in Store.Make(Store.Profile(profile)).Missing) if(!vain.Contains(need.Key)) more|=bring(need.Key,need.Value,need.Value.All(brought.Contains));
                if(!more && !next(w=>true)) break;
            }
            Remember(profile);
        }
        /// Writes down what each page asks for, for a day the list comes without the pages or without the mod.
        void Remember(string profile) {
            Func<ProfileMod,List<string>> now=x=>Words(Hold(x)).Select(s=>s.Id).ToList(); Func<ProfileMod,bool> differs=x=>!now(x).SequenceEqual(x.Asked??new List<string>());
            if(Store.Profile(profile).Mods.Any(differs)) Store.Change(profile,p=>{ foreach(var x in p.Mods) x.Asked=now(x); });
        }
        /// The player turns off or removes `id`: a page that asks for it does not bring it back.
        void Refused(ModProfile p,string id) {
            var all=Hold(p); var gone=all.FirstOrDefault(h=>h.Id==id); if(gone==null) return;
            foreach(var x in all.Where(x=>x.On)) foreach(var need in NeedsOf(x)) if(!need.File && !Gives(x,need) && Only(gone,x,need,all)) (p.Find(x.Id).NotNeeded??=new List<string>()).Add(need.Id);
        }
        /// The player installs or turns on `id`: it may be needed again.
        static void Wanted(ModProfile p,string id) { foreach(var x in p.Mods) x.NotNeeded?.RemoveAll(n=>n==id || id==ModLayout.Vise && n==ModNeeds.ViceHook); }
        /// Takes out what only came for others and nothing needs any more; its names. A mod that is off
        /// still needs what it needs, but it gives nothing to the others.
        List<string> Unneeded(ModProfile p) {
            var gone=new List<string>();
            for(bool again=true;again;) {
                again=false;
                foreach(var auto in p.Mods.Where(x=>x.Auto).ToList()) {
                    if(Store.Make(new ModProfile { Id=p.Id, Mods=p.Mods.Where(x=>x!=auto).ToList() }).Missing.ContainsKey(auto.Id)) continue;
                    var all=Hold(p); var it=all.First(x=>x.Id==auto.Id);
                    if(all.Any(x=>NeedsOf(x).Any(n=>!Gives(x,n) && Only(it,x,n,all)))) continue;
                    p.Mods.Remove(auto); gone.Add(auto.Name); again=true;
                }
            }
            return gone;
        }
        readonly Dictionary<string,HashSet<string>> pendingNot=new Dictionary<string,HashSet<string>>(StringComparer.Ordinal);
        /// The player's word on a need that `id`'s page names and its files do not show; before it is installed too.
        internal void SetNeeded(string id,string target,bool needed) {
            if(!ModCatalog.SafeId(id) || !ModCatalog.SafeId(target)) throw new ArgumentException("Unknown mod.");
            var p=Active; var all=Hold(p); var mine=all.FirstOrDefault(x=>x.Id==id); var x=mine ?? Picked(id);
            var ids=Wants(x,all).Where(w=>w.Target==target && !w.File).SelectMany(w=>w.Ids).ToList();
            if(ids.Count==0) throw new InvalidOperationException("Its files need "+NameOf(target)+", or nothing asks for it any more.");
            if(mine==null) { lock(gate) { if(!pendingNot.TryGetValue(id,out var set)) pendingNot[id]=set=new HashSet<string>(StringComparer.Ordinal); if(needed) set.ExceptWith(ids); else set.UnionWith(ids); } }
            else Store.Change(p.Id,y=>{ var m=y.Find(id); if(m==null) return; m.NotNeeded=(m.NotNeeded??new List<string>()).Except(ids).Concat(needed ? new List<string>() : ids).ToList(); });
        }
        /// The mod whose page is open and that is not in the profile, as it would be installed.
        Held Picked(string id,string kind=null) {
            string picked; HashSet<string> not; lock(gate) { pendingKind.TryGetValue(id,out picked); pendingNot.TryGetValue(id,out not); }
            var x=Look(id,Catalog.Find(id)?.Latest,picked ?? kind); if(not!=null) x.NotNeeded=not.ToList(); return x;
        }

        // ---- Telling them ---------------------------------------------------------------------

        /// Two mods that are both on, and the author of one says not to use it with the other.
        List<(Held By,Held Other,string Words)> Conflicts(List<Held> all) {
            var found=new List<(Held,Held,string)>();
            foreach(var by in all.Where(x=>x.On)) foreach(var said in Catalog.Said(by.Id).Where(s=>s.Kind=="conflict"))
                foreach(var other in all.Where(x=>x.On && x!=by && (said.Id==ModNeeds.ViceHook ? Ships(x,"ViceHook.dll") : Gives(x,new Need { Id=said.Id })))) found.Add((by,other,said.Words));
            return found;
        }
        /// What there is to know about `x` in the profile `all`, before trouble rather than after.
        List<Warn> Warns(Held x,List<Held> all) {
            var list=new List<Warn>(); var mod=Catalog.Find(x.Id);
            foreach(var c in Conflicts(all)) if(c.By==x || c.Other==x) list.Add(new Warn { Kind="conflict", Text=c.By==x ? "Its author says: “"+c.Words+"” "+c.Other.Name+" is on here." : c.By.Name+" is on here, and its author says: “"+c.Words+"”" });
            foreach(var w in Wants(x,all).Where(w=>w.State=="old" && !w.Declined))
                list.Add(new Warn { Kind="old", Text="It asks for "+w.Label+" "+w.Least+" or newer. This profile has "+w.Have+".", Fix=w.Target });
            // LarpCity's reports only: that is the build Liveleek comes from. Another port's say little here.
            var told=mod==null ? default : mod.Works.FirstOrDefault(w=>w.Build=="cnf");
            if(told.Reports>0 && told.Yes*2<told.Reports) list.Add(new Warn { Kind="reports", Text=(told.Yes==0 ? "No player of "+told.Reports : "Only "+told.Yes+" of "+told.Reports+" players")+" who reported on it could use it on "+told.Name+", the build Liveleek comes from." });
            if(mod!=null && mod.Archived) list.Add(new Warn { Kind="archived", Text="Its author has archived it, so no updates are expected." });
            // Only a list that was really read says that a mod is not on it.
            if(mod==null && Catalog.All.Any(m=>m.Listed.Length>0 || m.Works.Count>0)) list.Add(new Warn { Kind="unlisted", Text="No longer listed on PortWatch, so it gets no updates." });
            return list;
        }
        object WarnView(Warn w,List<Held> all) {
            // Offered only where the newest one is new enough.
            var mod=w.Fix==null ? null : Catalog.Find(w.Fix); string newer=mod==null ? null : UpdateFor(mod,all.FirstOrDefault(h=>h.Id==w.Fix)?.Version);
            return new { kind=w.Kind, text=w.Text, fix=newer==null ? null : new { id=w.Fix, name=NameOf(w.Fix), version=newer } };
        }

        sealed class Check {
            internal readonly Dictionary<string,List<string>> NeededBy=new Dictionary<string,List<string>>(StringComparer.Ordinal);
            internal readonly Dictionary<string,List<Warn>> Warns=new Dictionary<string,List<Warn>>(StringComparer.Ordinal);
            internal readonly List<(Held By,Want What)> Asks=new List<(Held,Want)>();
            internal List<Held> All;
        }
        string checkKey; Check check;
        /// The checks of a profile, made again only when it or the list changed; `now` is its plan.
        Check CheckOf(ModProfile p,ModStore.Plan now) {
            if(p==null || now==null) return null;
            // A job may have brought files without changing the profile.
            int done; lock(gate) done=jobsDone;
            string key=Catalog.Stamp+"|"+done+"|"+planKey+"|"+String.Join(",",p.Mods.Select(x=>String.Join("+",x.NotNeeded??new List<string>())+"/"+String.Join("+",x.Asked??new List<string>())));
            if(checkKey==key) return check;
            var made=new Check { All=Hold(p) };
            foreach(var x in made.All) {
                made.Warns[x.Id]=Warns(x,made.All); if(!x.On) continue;
                foreach(var giver in made.All.Where(h=>h.On && h!=x)) if(NeedsOf(x).Any(n=>!Gives(x,n) && Only(giver,x,n,made.All))) { if(!made.NeededBy.TryGetValue(giver.Id,out var by)) made.NeededBy[giver.Id]=by=new List<string>(); by.Add(x.Name); }
                foreach(var want in Wants(x,made.All)) if(!want.File && Open(want) && !now.Missing.ContainsKey(want.Target)) made.Asks.Add((x,want));
            }
            checkKey=key; return check=made;
        }
        static object WantView(Want w) { return new { id=w.Target, name=w.Label, state=w.State, least=w.Least, have=w.Have, words=w.Words, file=w.File, notNeeded=w.Declined }; }
        /// The needs on a mod's page: what it has, what it may also want, and what its install brings along.
        (object[] Needs,object[] Maybe,object[] Also,object[] Warnings) Needing(string id,ModProfile p,string kind) {
            var all=Hold(p); var x=all.FirstOrDefault(h=>h.Id==id); bool mine=x!=null;
            if(!mine) all.Add(x=Picked(id,kind));
            var wants=Wants(x,all); var maybe=new List<object>(); var seen=new HashSet<string>(wants.Select(w=>w.Target),StringComparer.Ordinal);
            foreach(var said in Catalog.Said(id).Where(s=>s.Kind=="maybe" || s.Kind=="need" && (x.Tool || Program(s.Id)))) {
                var need=new Need { Id=said.Id }; if(Gives(x,need)) continue;
                var by=all.FirstOrDefault(h=>h!=x && h.On && Gives(h,need)); string target=by!=null ? by.Id : said.Id==ModNeeds.ViceHook ? ModLayout.Vise : said.Id;
                if(seen.Add(target)) maybe.Add(new { id=target, name=NameOf(target), state=by!=null ? "on" : all.Any(h=>h.Id==target) ? "off" : "missing", words=said.Words });
            }
            var then=Hold(p); var it=then.FirstOrDefault(h=>h.Id==id); if(it==null) then.Add(it=Picked(id,kind)); bool goes=!mine || !x.On; it.On=true;
            var also=goes ? Along(new[]{it},then) : new List<(Held Mod,bool Was)>();
            var warns=Warns(it,then);
            foreach(var c in Conflicts(then)) if(c.By!=it && c.Other!=it && also.Any(a=>a.Mod==c.By || a.Mod==c.Other)) warns.Insert(0,new Warn { Kind="conflict", Text=(also.Any(a=>a.Mod==c.By) ? c.By.Name : c.Other.Name)+" comes with it. "+c.By.Name+"'s author says: “"+c.Words+"”" });
            return (wants.Select(WantView).ToArray(),maybe.ToArray(),also.Select(a=>(object)new { id=a.Mod.Id, name=a.Mod.Name, was=a.Was }).ToArray(),warns.Select(w=>WarnView(w,then)).ToArray());
        }
    }
}
