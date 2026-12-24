using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Security.AccessControl;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text.Json;
using System.Threading;
using System.Windows.Forms;

namespace Liveleek {
    // Inert tests of bringing saves in (1.3.58), on made-up folders only: every step of a copy
    // broken, held open and cut short, the backups it makes and puts back, and the window's side
    // of it (the folder used in place, going back, what is shown). No program is looked for: the
    // list of running ones is made up too.
    internal static class SaveTests {
        static void Require(bool condition,string message) { if(!condition) throw new Exception("Saves: "+message); }
        static string Refusal(string message,Action action) {
            try { action(); } catch(InvalidOperationException e) { return e.Message; } catch(IOException e) { return e.Message; } catch(UnauthorizedAccessException e) { return e.Message; }
            throw new Exception("Saves: "+message);
        }
        /// Every folder and file with its contents, so that "as it was" means every byte.
        static string Tree(string folder,params string[] without) {
            if(!Directory.Exists(folder)) return "";
            Func<string,bool> counted=p=>!without.Any(w=>p.Substring(folder.Length+1).StartsWith(w,StringComparison.OrdinalIgnoreCase));
            return String.Join("\n",Directory.EnumerateDirectories(folder,"*",SearchOption.AllDirectories).Where(counted).Select(d=>d.Substring(folder.Length)+"\\")
                .Concat(Directory.EnumerateFiles(folder,"*",SearchOption.AllDirectories).Where(counted).Select(f=>f.Substring(folder.Length)+" "+Convert.ToHexString(SHA256.HashData(File.ReadAllBytes(f)))+" "+File.GetLastWriteTimeUtc(f).Ticks))
                .OrderBy(x=>x,StringComparer.OrdinalIgnoreCase));
        }
        static void Clone(string from,string to) {
            Directory.CreateDirectory(to);
            foreach(string d in Directory.GetDirectories(from)) Clone(d,Path.Combine(to,Path.GetFileName(d)));
            // The lock file belongs to the process that is "killed": Windows removes it.
            foreach(string f in Directory.GetFiles(from)) if(Path.GetExtension(f)!=".lock") { string there=Path.Combine(to,Path.GetFileName(f)); File.Copy(f,there); File.SetLastWriteTimeUtc(there,File.GetLastWriteTimeUtc(f)); }
        }
        static FileStream Held(string file) { return new FileStream(file,FileMode.Open,FileAccess.Read,FileShare.Read); }
        static string Blob(string folder) { return Directory.EnumerateFiles(folder,"0",SearchOption.AllDirectories).First(); }
        /// The newest save's name and how many there are, as Liveleek reads them.
        static string Label(string titleFolder) { var slots=SaveSearch.ReadSlots(titleFolder); return slots.Count==0 ? "nothing" : slots[0].Label+" "+slots.Count; }
        static string StorageOf(string titleFolder) { string file=Path.Combine(titleFolder,"storage","profile.bin"); return File.Exists(file) ? File.ReadAllText(file) : "none"; }
        static string[] Work(string titleFolder) { return Directory.GetDirectories(titleFolder,"import-*"); }

        static readonly DateTime Day=new DateTime(2026,12,20,18,30,0,DateTimeKind.Utc), Now=new DateTime(2026,12,22,9,8,7);
        static readonly string[] Steps={ "copied saves","copied storage","copied own-storage","paired","moved saves","moved storage","placed saves" };
        /// The steps a copy goes through, with or without a storage folder on either side.
        static IEnumerable<(bool Own,bool Other,string Step)> EveryStep() {
            foreach(bool own in new[]{ true, false }) foreach(bool other in new[]{ true, false }) foreach(string step in Steps)
                if((step!="copied storage" || other) && (step!="copied own-storage" || own && !other)) yield return (own,other,step);
        }
        /// Liveleek's own backup of its saves, and the storage folder it goes back with.
        static string KeptStorage(string titleFolder) {
            var kept=SaveSearch.Backups(titleFolder).Where(b=>FirstLight(b.Saves)).ToList();
            if(kept.Count==0) return "no backup";
            string file=Path.Combine(kept[0].Storage,"profile.bin");
            return !Directory.Exists(kept[0].Storage) ? "no folder" : File.Exists(file) ? File.ReadAllText(file) : "none";
        }

        /// Liveleek's own folder with one save and its storage, and another build's with two.
        sealed class Case {
            internal string Own, Other, Title;
            internal SaveSet Source { get { return SaveSearch.SetsIn(Other,"Other","test",SaveSearch.Title).First(s=>s.Direct); } }
            internal string SourceSaves { get { return Path.Combine(Other,SaveSearch.Title,"saves"); } }
            internal Case(string root,bool ownStorage=true,bool otherStorage=true) {
                string at=Path.Combine(root,"case-"+Guid.NewGuid().ToString("N").Substring(0,8));
                Own=Path.Combine(at,"Liveleek","data"); Other=Path.Combine(at,"Other","data"); Title=Path.Combine(Own,SaveSearch.Title);
                SaveSamples.Build(Own,SaveSearch.Title,Day.AddDays(-30),("First Light",4.0));
                SaveSamples.Build(Other,SaveSearch.Title,Day,("Harbour Run",52.47),("Night Shift",37.62));
                File.WriteAllText(Path.Combine(Title,"storage","profile.bin"),"own storage");
                File.WriteAllText(Path.Combine(Title,"settings.ini"),"kept");
                if(!ownStorage) Directory.Delete(Path.Combine(Title,"storage"),true);
                if(!otherStorage) Directory.Delete(Path.Combine(Other,SaveSearch.Title,"storage"),true);
            }
            internal string Copy() { return SaveSearch.Copy(Source,Title,Now); }
            /// Nothing Liveleek had is gone: in place, or whole in a backup.
            internal bool OwnSafe() {
                return Directory.GetDirectories(Title,"saves*").Any(FirstLight) &&
                    Directory.GetDirectories(Title,"storage*").Any(d=>File.Exists(Path.Combine(d,"profile.bin")) && File.ReadAllText(Path.Combine(d,"profile.bin"))=="own storage");
            }
        }
        static bool FirstLight(string folder) {
            return Directory.EnumerateFiles(folder,"0",SearchOption.AllDirectories).Any(f=>SaveSearch.ReadHeader(File.ReadAllBytes(f),"SARC0015")?.Label=="First Light");
        }

        internal static void Run(string root) {
            root=Path.Combine(root,"saves-tests");
            var names=SaveSearch.ProcessNames;
            // Launchers are not runtimes: an open one stops nothing.
            SaveSearch.ProcessNames=()=>new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "explorer","Liveleek","vodka-launcher" };
            try { Reading(root); Copies(root); Refused(root); Broken(root); HeldOpen(root); Killed(root); Storage(root); PutBack(root); foreach(var fault in Faults) fault.Run(Path.Combine(root,fault.Name)); }
            finally { SaveSearch.ProcessNames=names; SaveSearch.CopyStep=null; }
        }

        /// What counts as a save is what the runtime itself would open.
        static void Reading(string root) {
            string at=Path.Combine(root,"reading"), title=Path.Combine(at,"data",SaveSearch.Title);
            string v3=SaveSamples.Write(title,"SARC0001",3,SaveSamples.Header("Third",30,1,Day)), v4=SaveSamples.Write(title,"SARC0001",4,SaveSamples.Header("Fourth",40,1,Day.AddDays(1)));
            string container=Path.GetDirectoryName(v3);
            Func<string> now=()=>SaveSearch.ReadSlots(title).Single().Label;
            Require(now()=="Fourth","the highest version is not the one read");
            File.Delete(Path.Combine(v4,"0"));
            Require(now()=="Third","a version without its data is shown");
            File.WriteAllBytes(Path.Combine(v4,"0"),SaveSamples.Header("Fourth",40,1,Day)); File.WriteAllBytes(Path.Combine(v4,"blobs"),BitConverter.GetBytes(2u));
            Require(now()=="Third","a version whose count does not fit is shown");
            File.WriteAllBytes(Path.Combine(v4,"blobs"),BitConverter.GetBytes(1u)); File.WriteAllBytes(Path.Combine(v4,"manifest"),SaveSamples.Manifest("SARC0002","","blob"));
            Require(now()=="Third","a version of another container is shown");
            File.WriteAllBytes(Path.Combine(v4,"manifest"),SaveSamples.Manifest("SARC0001","","blob")); Require(now()=="Fourth","a mended version is not read");
            Directory.Move(v4,Path.Combine(container,"v04"));
            Require(now()=="Third","a version folder the runtime does not read is shown");
            Directory.Move(container,container+".gone");
            Require(SaveSearch.ReadSlots(title).Count==0,"a save the runtime deleted is shown");
            // Under another user the runtime finds nothing: shown, never offered.
            string elsewhere=Path.Combine(at,"Elsewhere","data"), users=Path.Combine(elsewhere,SaveSearch.Title,"saves");
            SaveSamples.Build(elsewhere,SaveSearch.Title,Day,("Open Road",9.0));
            Directory.Move(Path.Combine(users,SaveSearch.User),Path.Combine(users,"0009000000000007"));
            var wrong=SaveSearch.SetsIn(elsewhere,"Elsewhere","test",SaveSearch.Title).Single();
            Require(!wrong.Loads && !wrong.InPlace && wrong.Note.Contains("only shown"),"saves where the runtime does not look are offered");
            string told=Refusal("saves the runtime cannot find were copied",()=>SaveSearch.Copy(wrong,Path.Combine(at,"to",SaveSearch.Title),Now));
            Require(told.Contains("would not find") && !Directory.Exists(Path.Combine(at,"to")),"a refused copy made a folder: "+told);
            // The layout before versions is copied, and never used in place (the runtime rewrites it).
            string old=Path.Combine(at,"Old","data"), bare=Path.Combine(old,SaveSearch.Title,"saves",SaveSearch.User,SaveSamples.Service,"SARC0003");
            Directory.CreateDirectory(bare); File.WriteAllBytes(Path.Combine(bare,"blob"),SaveSamples.Header("Paper Trail",19.8,3,Day));
            var before=SaveSearch.SetsIn(old,"Old","test",SaveSearch.Title).Single();
            Require(before.Loads && !before.InPlace && before.Note.Contains("older layout") && before.Slots[0].Label=="Paper Trail","saves in the older layout");
            // What the runtime passes over there: a name with a dot, and a folder it has moved to versions already.
            string cells=Path.GetDirectoryName(bare);
            Directory.Move(bare,bare+".bak");
            Require(SaveSearch.SetsIn(old,"Old","test",SaveSearch.Title).Count==0,"a folder the runtime passes over is offered");
            Directory.Move(bare+".bak",bare); File.Move(Path.Combine(bare,"blob"),Path.Combine(bare,"blob.tmp"));
            Require(SaveSearch.SetsIn(old,"Old","test",SaveSearch.Title).Count==0,"a file the runtime passes over is offered");
            File.Move(Path.Combine(bare,"blob.tmp"),Path.Combine(bare,"blob"));
            string newer=SaveSamples.Write(Path.Combine(old,SaveSearch.Title),"SARC0003",1,SaveSamples.Header("Newer",25,3,Day));
            Require(Path.GetDirectoryName(Path.GetDirectoryName(newer))==cells && SaveSearch.SetsIn(old,"Old","test",SaveSearch.Title).Single().Slots.Single().Label=="Newer","a save the runtime has moved to versions is shown twice");
            // A folder called Data that belongs to something else is walked through.
            string drive=Path.Combine(at,"drive"), install=Path.Combine(drive,"Data","Games","Darner");
            SaveSamples.Build(Path.Combine(install,"data"),SaveSearch.Title,Day,("Night Shift",41.0)); File.WriteAllText(Path.Combine(install,"darner.exe"),"inert test file");
            var walked=SaveSearch.Find(Path.Combine(at,"none"),"",SaveSearch.Title,true,TimeSpan.FromSeconds(30),CancellationToken.None,null,new[]{drive},new string[0]).Sets;
            Require(walked.Count==1 && walked[0].Build=="Darner","an install inside a folder called Data is not found");
            // What a folder picked by hand can mean.
            string data=Path.Combine(install,"data"), saves=Path.Combine(data,SaveSearch.Title,"saves");
            foreach(string pick in new[]{ install, data, Path.Combine(data,SaveSearch.Title), saves, Path.Combine(saves,SaveSearch.User) })
                Require(SaveSearch.DataFolders(pick).Any(d=>SaveSearch.SetsIn(d,"","",SaveSearch.Title).Count==1),"nothing is found for the folder picked: "+pick);
        }

        static void Copies(string root) {
            var c=new Case(root);
            string other=Tree(c.Other), said=c.Copy();
            Require(Tree(c.Other)==other,"copying changed the other build's folder");
            Require(Label(c.Title)=="Harbour Run 2" && StorageOf(c.Title)=="inert test storage" && SaveSearch.ReadSlots(c.Title)[0].Story==52.5,"the copied saves are not the ones Liveleek now reads");
            string saves=Path.Combine(c.Title,"saves-backup-20261222-090807"), storage=Path.Combine(c.Title,"storage-backup-20261222-090807");
            Require(said.StartsWith("Copied 7 files.") && said.Contains(Path.GetFileName(saves)) && said.Contains(Path.GetFileName(storage)),"the copy does not say where the earlier saves are: "+said);
            Require(Directory.EnumerateFiles(saves,"0",SearchOption.AllDirectories).Count()==1 && File.ReadAllText(Path.Combine(storage,"profile.bin"))=="own storage" && c.OwnSafe(),"the earlier saves were merged with the new ones, or are not whole in the backup");
            Require(File.ReadAllText(Path.Combine(c.Title,"settings.ini"))=="kept" && Work(c.Title).Length==0 && !File.Exists(Path.Combine(c.Title,"liveleek-import.lock")),"the title's other files were lost, or the copy left something behind");
            // The backup is listed as one, apart from the saves in use.
            var sets=SaveSearch.SetsIn(c.Own,"Liveleek","test",SaveSearch.Title,true);
            Require(sets.Count==2 && sets[0].Slots.Count==2 && sets[1].Backup==Now && sets[1].Slots.Single().Label=="First Light" && SaveSearch.SetsIn(c.Own,"Liveleek","test",SaveSearch.Title).Count==1,"a backup is read as the saves in use, or not found");
            // Two copies in one second: both succeed and neither backup is touched.
            string first=Tree(saves)+Tree(storage), again=c.Copy();
            Require(again.Contains("saves-backup-20261222-090807-2") && Tree(saves)+Tree(storage)==first && Directory.GetDirectories(c.Title,"saves-backup-*").Length==2,"a second copy in the same second: "+again);
            Require(SaveSearch.Backups(c.Title).Count==2 && SaveSearch.Backups(c.Title)[0].Folder.EndsWith("-2"),"the backups are not listed newest first");
            // A read-only save is copied, and does not stop the next copy.
            string marked=Blob(c.SourceSaves);
            File.SetAttributes(marked,FileAttributes.ReadOnly);
            c.Copy(); c.Copy();
            File.SetAttributes(marked,FileAttributes.Normal);
            Require(Label(c.Title)=="Harbour Run 2" && Work(c.Title).Length==0 && Directory.EnumerateFiles(Path.Combine(c.Title,"saves"),"*",SearchOption.AllDirectories).All(f=>(File.GetAttributes(f)&FileAttributes.ReadOnly)==0),
                "a read-only save was not copied, or stays read-only where the game must write");
            // Read-only files among Liveleek's own saves.
            var r=new Case(root);
            foreach(string f in Directory.EnumerateFiles(Path.Combine(r.Title,"saves"),"*",SearchOption.AllDirectories)) File.SetAttributes(f,FileAttributes.ReadOnly);
            r.Copy();
            Require(Label(r.Title)=="Harbour Run 2" && r.OwnSafe(),"read-only saves of Liveleek's own stopped a copy");
            foreach(string f in Directory.EnumerateFiles(r.Title,"*",SearchOption.AllDirectories)) File.SetAttributes(f,FileAttributes.Normal);
            // Into a title folder with nothing in it, and into one that is not there.
            foreach(bool there in new[]{ true, false }) {
                string empty=Path.Combine(root,"fresh-"+there,"data",SaveSearch.Title);
                if(there) Directory.CreateDirectory(empty);
                string made=SaveSearch.Copy(c.Source,empty,Now);
                Require(!made.Contains("backup") && Label(empty)=="Harbour Run 2" && Directory.GetDirectories(empty).Length==2,"a copy into an empty folder is wrong: "+made);
            }
            // A profile nested in Liveleek's own title folder is not inside what is moved aside.
            var n=new Case(root);
            SaveSamples.Build(n.Title,SaveSearch.Title,Day.AddDays(-2),("Long Way Round",30.69));
            SaveSearch.Copy(SaveSearch.SetsIn(n.Own,"Liveleek","test",SaveSearch.Title).Single(s=>!s.Direct),n.Title,Now);
            Require(Label(n.Title)=="Long Way Round 1" && n.OwnSafe(),"saves nested in Liveleek's own folder cannot be brought in");
        }

        static void Refused(string root) {
            var c=new Case(root); string before=Tree(c.Own);
            Refusal("a set was copied onto itself",()=>SaveSearch.Copy(SaveSearch.SetsIn(c.Own,"Liveleek","test",SaveSearch.Title).Single(),c.Title,Now));
            Refusal("a set was copied into a folder inside it",()=>SaveSearch.Copy(c.Source,Path.Combine(c.Source.Folder,"saves","inner"),Now));
            var inside=c.Source; inside.Folder=Path.Combine(c.Title,"saves","x");
            Refusal("a set was copied from what is about to be moved aside",()=>SaveSearch.Copy(inside,c.Title,Now));
            var gone=new Case(root); var lost=gone.Source; Directory.Delete(gone.SourceSaves,true);
            Refusal("a set that is no longer there was copied",()=>SaveSearch.Copy(lost,c.Title,Now));
            Require(SaveSearch.Again(lost,SaveSearch.Title)==null,"a set that is gone is still found");
            // Any runtime, whoever started it, before the copy or while it is made.
            var quiet=SaveSearch.ProcessNames;
            foreach(string running in new[]{ "larp","larp-compat","LARP","vodka","victory","darner" }) {
                SaveSearch.ProcessNames=()=>new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "explorer", running };
                string told=Refusal("saves were copied while "+running+" runs",()=>c.Copy());
                Require(told.Contains(running+".exe",StringComparison.OrdinalIgnoreCase),"the running game is not named: "+told);
            }
            int asked=0;
            SaveSearch.ProcessNames=()=>new HashSet<string> { ++asked==1 ? "explorer" : "larp" };
            Refusal("a game started during the copy was not noticed",()=>c.Copy());
            Require(asked==2,"the programs are not looked at again before anything is moved");
            SaveSearch.ProcessNames=quiet;
            // Two launchers at once: the second is told, and leaves the first one's work alone.
            string work=Path.Combine(c.Title,"import-20261222-090807-other.tmp"); Directory.CreateDirectory(Path.Combine(work,"saves"));
            using(new FileStream(Path.Combine(c.Title,"liveleek-import.lock"),FileMode.Create,FileAccess.ReadWrite,FileShare.None,1,FileOptions.DeleteOnClose)) {
                string told=Refusal("two copies ran at once",()=>c.Copy());
                Require(told.Contains("Another Liveleek window") && Directory.Exists(work),"a copy beside another one: "+told);
                Require(SaveSearch.CutShort(c.Title)!=null,"the game may start while saves are being copied");
            }
            Directory.Delete(work,true);
            Require(Tree(c.Own)==before,"a refused copy changed Liveleek's data");
            c.Copy();
            Require(Label(c.Title)=="Harbour Run 2","the copy after the refusals failed");
        }

        /// An error at every step: all is as it was, and the next copy works.
        static void Broken(string root) {
            foreach(var (ownStorage,otherStorage,step) in EveryStep()) {
                var c=new Case(root,ownStorage,otherStorage); string own=Tree(c.Own), other=Tree(c.Other);
                SaveSearch.CopyStep=s=>{ if(s==step) throw new IOException("made up at "+step); };
                string told=Refusal("a copy broken at \""+step+"\" succeeded",()=>c.Copy());
                SaveSearch.CopyStep=null;
                Require(told=="made up at "+step && Tree(c.Own)==own && Tree(c.Other)==other,"a copy that failed at \""+step+"\" ("+(ownStorage ? "with" : "without")+" its own storage) left something changed: "+told);
                Require(SaveSearch.Unfinished(c.Title)==null && SaveSearch.CutShort(c.Title)==null,"a failure at \""+step+"\" that was put right is called unfinished");
                c.Copy();
                string mine=ownStorage ? "own storage" : "none";
                Require(Label(c.Title)=="Harbour Run 2" && StorageOf(c.Title)==(otherStorage ? "inert test storage" : mine) && KeptStorage(c.Title)==mine,"the copy after a failure at \""+step+"\"");
            }
            // The other build saves while it is copied; a file of the copy goes missing.
            var w=new Case(root); string was=Tree(w.Own);
            SaveSearch.CopyStep=s=>{ if(s=="copied saves") File.AppendAllText(Blob(w.SourceSaves),"more"); };
            Require(Refusal("saves that changed during the copy were taken",()=>w.Copy()).Contains("changed while") && Tree(w.Own)==was,"saves that changed during the copy");
            SaveSearch.CopyStep=s=>{ if(s=="copied saves") File.Delete(Blob(Work(w.Title).Single())); };
            Require(Refusal("an incomplete copy was taken",()=>w.Copy()).Contains("did not match") && Tree(w.Own)==was,"an incomplete copy");
            SaveSearch.CopyStep=null;
        }

        /// Real files held open by "another program" at each step.
        static void HeldOpen(string root) {
            FileStream held=null;
            // A file of the source, locked whole; then one a program is writing.
            foreach(bool writing in new[]{ false, true }) {
                var c=new Case(root); string own=Tree(c.Own);
                using(new FileStream(Blob(c.SourceSaves),FileMode.Open,writing ? FileAccess.Write : FileAccess.Read,writing ? FileShare.ReadWrite : FileShare.None)) Refusal("a save another program has open was copied",()=>c.Copy());
                Require(Tree(c.Own)==own,"a locked source changed Liveleek's data");
                c.Copy();
                Require(Label(c.Title)=="Harbour Run 2","the copy after a locked source");
            }
            // One of Liveleek's own: nothing can be moved aside.
            foreach(string part in new[]{ "saves","storage" }) {
                var c=new Case(root); string own=Tree(c.Own);
                using(Held(Directory.EnumerateFiles(Path.Combine(c.Title,part),"*",SearchOption.AllDirectories).First())) Refusal("saves in use were moved aside",()=>c.Copy());
                Require(Tree(c.Own)==own && SaveSearch.Backups(c.Title).Count==0,"Liveleek's own "+part+" held open: something changed");
            }
            // The new storage, still in the work folder: the new saves come out again and the old ones go back.
            {
                var c=new Case(root); string own=Tree(c.Own);
                SaveSearch.CopyStep=s=>{ if(s=="placed saves") held=Held(Path.Combine(Work(c.Title).Single(),"storage","profile.bin")); };
                Refusal("a copy whose storage could not be placed succeeded",()=>c.Copy());
                SaveSearch.CopyStep=null;
                Require(Tree(c.Own,SaveSearch.Title+"\\import-")==own && Label(c.Title)=="First Light 1" && StorageOf(c.Title)=="own storage" && SaveSearch.CutShort(c.Title)==null,"the new storage held open: Liveleek's own were not put back");
                held.Dispose(); c.Copy();
                Require(Work(c.Title).Length==0 && Label(c.Title)=="Harbour Run 2","what a failed copy left is not cleared by the next");
            }
            // The work folder itself: both are in place, so the copy has succeeded whatever becomes of it.
            {
                var c=new Case(root);
                SaveSearch.CopyStep=s=>{ if(s=="placed saves") { string f=Path.Combine(Work(c.Title).Single(),"scan.log"); File.WriteAllText(f,"x"); held=Held(f); } };
                string said=c.Copy();
                SaveSearch.CopyStep=null;
                Require(said.StartsWith("Copied 7") && Label(c.Title)=="Harbour Run 2" && StorageOf(c.Title)=="inert test storage" && c.OwnSafe() && SaveSearch.CutShort(c.Title)==null,"the work folder held open undid a finished copy: "+said);
                held.Dispose(); c.Copy();
                Require(Work(c.Title).Length==0,"the work folder left behind is not cleared");
            }
            // What was moved aside cannot come back: it is kept, named, and put back later.
            foreach(string step in new[]{ "moved saves","moved storage","placed saves" }) {
                var c=new Case(root);
                SaveSearch.CopyStep=s=>{ if(s!=step) return; held=Held(Blob(SaveSearch.Backups(c.Title)[0].Saves)); throw new IOException("made up"); };
                string told=Refusal("a copy broken at \""+step+"\" succeeded",()=>c.Copy());
                SaveSearch.CopyStep=null;
                Require(c.OwnSafe() && told.Contains("saves-backup-20261222-090807") && (step=="moved saves")!=told.Contains("storage-backup-20261222-090807") && told.Contains(c.Title),"saves that could not be put back are not named: "+told);
                var kept=SaveSearch.Unfinished(c.Title);
                Require(kept!=null && kept[0]=="saves-backup-20261222-090807" && SaveSearch.CutShort(c.Title)!=null,"the game may start without the saves that could not be put back at \""+step+"\"");
                // Still held: it says so again and changes nothing.
                string stuck=Tree(c.Title);
                Require(Refusal("saves held open were put back",()=>SaveSearch.Mend(c.Title,Now.AddMinutes(1))).Contains("saves-backup-20261222-090807") && Tree(c.Title)==stuck && SaveSearch.CutShort(c.Title)!=null,"a second try while the folder is still held");
                held.Dispose();
                string back=SaveSearch.Mend(c.Title,Now.AddMinutes(1));
                Require(back.Contains("back in its place") && Label(c.Title)=="First Light 1" && StorageOf(c.Title)=="own storage" && SaveSearch.Backups(c.Title).Count==0 && Work(c.Title).Length==0 && SaveSearch.CutShort(c.Title)==null && SaveSearch.Unfinished(c.Title)==null,"the saves were not put back after \""+step+"\": "+back);
                c.Copy();
                Require(Label(c.Title)=="Harbour Run 2" && c.OwnSafe() && Work(c.Title).Length==0,"the copy after putting back");
            }
            // The new saves cannot come out again: Liveleek's own stay in the backup, both halves.
            {
                var c=new Case(root);
                SaveSearch.CopyStep=s=>{ if(s!="placed saves") return; held=Held(Blob(Path.Combine(c.Title,"saves"))); throw new IOException("made up"); };
                string told=Refusal("a broken copy succeeded",()=>c.Copy());
                SaveSearch.CopyStep=null; held.Dispose();
                Require(c.OwnSafe() && told.Contains("saves-backup-") && told.Contains("storage-backup-") && SaveSearch.CutShort(c.Title)!=null,"new saves held open: "+told);
                // The half that could go back is not separated from the other by a copy made next.
                c.Copy();
                Require(Label(c.Title)=="Harbour Run 2" && KeptStorage(c.Title)=="own storage" && SaveSearch.Backups(c.Title).Count==1 && SaveSearch.CutShort(c.Title)==null,"a copy over half a copy parted the saves from their storage");
            }
            // The saves went back and the storage folder could not: the next copy brings it back first.
            {
                var c=new Case(root);
                SaveSearch.CopyStep=s=>{ if(s!="moved storage") return; held=Held(Path.Combine(SaveSearch.Backups(c.Title)[0].Storage,"profile.bin")); throw new IOException("made up"); };
                string told=Refusal("a broken copy succeeded",()=>c.Copy());
                SaveSearch.CopyStep=null;
                Require(Label(c.Title)=="First Light 1" && StorageOf(c.Title)=="none" && told.Contains("storage-backup-") && SaveSearch.CutShort(c.Title)!=null,"the game may start on saves whose storage folder is not back: "+told);
                held.Dispose(); c.Copy();
                Require(KeptStorage(c.Title)=="own storage" && SaveSearch.Backups(c.Title).Count==1,"a copy after half a rollback parted the saves from their storage");
            }
            // A copy that failed before anything was moved, and whose work folder could not be cleared: play on.
            {
                var c=new Case(root,false);
                SaveSearch.CopyStep=s=>{ if(s!="copied storage") return; held=Held(Path.Combine(Work(c.Title).Single(),"storage","profile.bin")); throw new IOException("made up"); };
                Refusal("a broken copy succeeded",()=>c.Copy());
                SaveSearch.CopyStep=null;
                Require(Work(c.Title).Length==1 && Label(c.Title)=="First Light 1" && SaveSearch.CutShort(c.Title)==null && SaveSearch.Unfinished(c.Title)==null,"whole saves are called cut short because of a folder that was left");
                held.Dispose(); c.Copy();
                Require(Work(c.Title).Length==0,"the folder that was left stays for ever");
            }
        }

        /// The launcher killed (or the power lost) at every step: the folder as it stood then, taken
        /// from the middle of a real copy.
        static void Killed(string root) {
            foreach(var (ownStorage,otherStorage,step) in EveryStep()) {
                var c=new Case(root,ownStorage,otherStorage); string before=Tree(c.Title), mine=ownStorage ? "own storage" : "none", dead=Path.Combine(root,"dead-"+Guid.NewGuid().ToString("N").Substring(0,8),"data"), title=Path.Combine(dead,SaveSearch.Title);
                SaveSearch.CopyStep=s=>{ if(s==step) Clone(c.Own,dead); };
                c.Copy();
                SaveSearch.CopyStep=null;
                string what="killed at \""+step+"\" ("+(ownStorage ? "with" : "without")+" its own storage, "+(otherStorage ? "with" : "without")+" the other's)";
                // Without a storage folder to bring, the copy is whole once the saves are in place.
                bool whole=step=="placed saves" && !otherStorage, moved=!whole && (step.StartsWith("moved") || step.StartsWith("placed"));
                var kept=SaveSearch.Unfinished(title); string refused=SaveSearch.CutShort(title);
                Require(moved==(refused!=null) && moved==(kept!=null),what+": the start is "+(refused==null ? "not refused" : "refused: "+refused));
                if(!moved) Require(Label(title)==(whole ? "Harbour Run 2" : "First Light 1"),what+": nothing was half done");
                else {
                    Require(kept[0]=="saves-backup-20261222-090807" && refused.Contains(kept[0]) && SaveSearch.SetsIn(dead,"Liveleek","test",SaveSearch.Title,true).Any(s=>s.Folder==Path.Combine(title,kept[0])),what+": the backup is not named or listed: "+refused);
                    // Put back, in copies of the dead folder: every byte is as it was before the copy.
                    string twin=dead+"-back", at=Path.Combine(twin,SaveSearch.Title); Clone(dead,twin);
                    SaveSearch.Mend(at,Now.AddMinutes(1));
                    Require(Tree(at)==before && SaveSearch.CutShort(at)==null,what+": Liveleek's own did not come back whole");
                    // The same from the list, and with the marker's text lost along with the power.
                    twin=dead+"-list"; at=Path.Combine(twin,SaveSearch.Title); Clone(dead,twin);
                    File.WriteAllBytes(Path.Combine(Work(at).Single(),"moving"),new byte[24]);
                    Require(SaveSearch.CutShort(at)!=null,what+": not seen once the marker's text is lost");
                    SaveSearch.Copy(SaveSearch.Backups(at).First(b=>FirstLight(b.Saves)),at,Now.AddMinutes(1));
                    Require(Label(at)=="First Light 1" && StorageOf(at)==mine && Work(at).Length==0 && SaveSearch.CutShort(at)==null,what+": the backup put back from the list");
                    // Played since, by a game started some other way: that is kept too.
                    twin=dead+"-played"; at=Path.Combine(twin,SaveSearch.Title); Clone(dead,twin);
                    SaveSamples.Write(at,"SARC0009",1,SaveSamples.Header("Wrong Turn",1,9,Day.AddDays(1)));
                    Directory.CreateDirectory(Path.Combine(at,"storage")); File.WriteAllText(Path.Combine(at,"storage","played.bin"),"played since");
                    SaveSearch.Mend(at,Now.AddMinutes(1));
                    Require(Label(at)=="First Light 1" && StorageOf(at)==mine && Directory.EnumerateFiles(at,"played.bin",SearchOption.AllDirectories).Any()
                        && SaveSearch.Backups(at).Any(b=>b.Slots.Any(s=>s.Label=="Wrong Turn")),what+": what was played since is gone");
                }
                // Or the copy is made again: Liveleek's own saves stay with their own storage folder.
                SaveSearch.Copy(c.Source,title,Now.AddMinutes(2));
                Require(Label(title)=="Harbour Run 2" && StorageOf(title)==(otherStorage ? "inert test storage" : mine) && SaveSearch.CutShort(title)==null && KeptStorage(title)==mine && Work(title).Length==0,what+": the copy made again");
                SaveSearch.Copy(SaveSearch.Backups(title).First(b=>FirstLight(b.Saves)),title,Now.AddMinutes(3));
                Require(Label(title)=="First Light 1" && StorageOf(title)==mine,what+": the backup put back after that");
            }
            // Nothing was there before the copy: it can be taken out again.
            {
                var c=new Case(root); string dead=Path.Combine(root,"dead-fresh","data"), title=Path.Combine(dead,SaveSearch.Title), empty=Path.Combine(root,"fresh-cut","data",SaveSearch.Title);
                SaveSearch.CopyStep=s=>{ if(s=="placed saves") Clone(Path.GetDirectoryName(empty),dead); };
                SaveSearch.Copy(c.Source,empty,Now);
                SaveSearch.CopyStep=null;
                Require(SaveSearch.Unfinished(title).Length==0 && SaveSearch.CutShort(title).Contains("take it out"),"half a copy into an empty folder is not noticed");
                SaveSearch.Mend(title,Now);
                Require(Directory.GetDirectories(title).Length==0 && SaveSearch.CutShort(title)==null,"half a copy into an empty folder cannot be taken out");
            }
            // Liveleek's own saves reached through a link (kept on another drive): a copy cut short is mended all the same.
            {
                FileStream held=null;
                var c=new Case(root); string user=Path.Combine(c.Title,"saves",SaveSearch.User), far=Path.Combine(root,"far");
                Directory.Move(user,far);
                using(var link=System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo("cmd.exe","/c mklink /J \""+user+"\" \""+far+"\"") { UseShellExecute=false, CreateNoWindow=true, RedirectStandardOutput=true })) link.WaitForExit();
                Require(Label(c.Title)=="First Light 1","saves behind a link are not read");
                SaveSearch.CopyStep=s=>{ if(s!="moved saves") return; held=Held(Blob(SaveSearch.Backups(c.Title)[0].Saves)); throw new IOException("made up"); };
                Refusal("a broken copy succeeded",()=>c.Copy());
                SaveSearch.CopyStep=null; held.Dispose();
                if(SaveSearch.CutShort(c.Title)!=null) SaveSearch.Mend(c.Title,Now);
                Require(Label(c.Title)=="First Light 1" && SaveSearch.CutShort(c.Title)==null,"saves behind a link could not be put back");
                c.Copy(); SaveSearch.Copy(SaveSearch.Backups(c.Title).Single(),c.Title,Now.AddMinutes(1));
                Require(Label(c.Title)=="First Light 1" && StorageOf(c.Title)=="own storage" && FirstLight(far),"a backup behind a link could not be put back");
                // Links go one by one: removing a whole folder stops at them.
                foreach(string d in Directory.GetDirectories(c.Title,"saves*").Select(d=>Path.Combine(d,SaveSearch.User)).Where(d=>Directory.Exists(d) && (File.GetAttributes(d) & FileAttributes.ReparsePoint)!=0)) Directory.Delete(d);
            }
            // Without a storage folder for another reason, or a fresh install: the game may start.
            var p=new Case(root,false);
            Require(SaveSearch.CutShort(p.Title)==null && SaveSearch.CutShort(Path.Combine(root,"never","data",SaveSearch.Title))==null,"a start is refused though no copy was cut short");
        }

        static void Storage(string root) {
            // The other build has no storage folder, or an empty one: Liveleek's own stays, and it says so.
            foreach(bool empty in new[]{ false, true }) {
                var c=new Case(root,true,false);
                if(empty) Directory.CreateDirectory(Path.Combine(c.Other,SaveSearch.Title,"storage"));
                Require(!c.Source.HasStorage && c.Source.Note.Contains("storage folder"),"a missing storage folder is not pointed out");
                string said=c.Copy();
                Require(Label(c.Title)=="Harbour Run 2" && StorageOf(c.Title)=="own storage" && said.Contains("own was left") && said.Contains("storage-backup-20261222-090807"),"without a storage folder to copy: "+said);
                Require(KeptStorage(c.Title)=="own storage","the backup has no copy of the storage folder that stayed in use");
                // Whatever happens to it from now on, the backup brings its own along: the game wrote to it, or ...
                File.WriteAllText(Path.Combine(c.Title,"storage","profile.bin"),"played since");
                // ... another build's came in its place.
                if(empty) SaveSearch.Copy(new Case(root).Source,c.Title,Now.AddMinutes(1));
                SaveSearch.Copy(SaveSearch.Backups(c.Title).Single(b=>FirstLight(b.Saves)),c.Title,Now.AddMinutes(2));
                Require(Label(c.Title)=="First Light 1" && StorageOf(c.Title)=="own storage","Liveleek's own saves came back with storage that is not theirs: "+StorageOf(c.Title));
                Require(Directory.EnumerateFiles(c.Title,"profile.bin",SearchOption.AllDirectories).Any(f=>File.ReadAllText(f)=="played since"),"what the game wrote since is gone");
            }
            Require(new Case(root,false,false).Copy().Contains("may start from the beginning"),"no storage on either side is not said");
            // Liveleek had none: its backup says so, and putting it back takes the copied one away again.
            var none=new Case(root,false); none.Copy();
            var kept=SaveSearch.Backups(none.Title).Single();
            Require(Directory.Exists(kept.Storage) && !kept.HasStorage && StorageOf(none.Title)=="inert test storage","a copy where there was no storage");
            SaveSearch.Copy(kept,none.Title,Now.AddMinutes(1));
            Require(Label(none.Title)=="First Light 1" && StorageOf(none.Title)=="none","another build's storage stays with saves it does not belong to");
        }

        static void PutBack(string root) {
            var c=new Case(root); c.Copy();
            string kept=Tree(Path.Combine(c.Title,"saves-backup-20261222-090807")), said=SaveSearch.Copy(SaveSearch.Backups(c.Title).Single(),c.Title,Now.AddMinutes(5));
            Require(said.StartsWith("Put back 4 files.") && Label(c.Title)=="First Light 1" && StorageOf(c.Title)=="own storage","putting a backup back: "+said);
            var all=SaveSearch.Backups(c.Title);
            Require(all.Count==2 && all[0].Slots.Count==2 && Tree(all[1].Saves)==kept,"what putting back replaced is not kept, or the backup itself changed");
            SaveSearch.Copy(all[0],c.Title,Now.AddMinutes(6));
            Require(Label(c.Title)=="Harbour Run 2","and forth again");
        }

        // ---- what an independent check of 1.3.58 found -----------------------------------------
        // One made-up case for each, so that each can also be run alone. They hold to one rule: a
        // readable pair (saves and storage) is never lost, mixed or overwritten, and what cannot be
        // read is an error, never "empty".

        internal static readonly (string Name,Action<string> Run)[] Faults={
            ("unread-played",UnreadPlayed), ("unread-own-storage",UnreadOwnStorage), ("unread-source",UnreadSource),
            ("storage-alone",StorageAlone), ("storage-alone-cut",StorageAloneCut),
            ("torn-source",TornSource), ("cut-source",CutSource), ("marker-held",MarkerHeld), ("clock-back",ClockBack),
            ("storage-written",StorageWritten), ("storage-new",StorageNew), ("two-tries",TwoTries),
            ("work-folders",OthersWork), ("dead-link",DeadLink), ("order",Order),
            ("back-cut",BackCut), ("marker-stays",MarkerStays), ("far-down",FarDown)
        };
        /// A folder whose contents nobody may list, until it is disposed.
        internal sealed class Closed : IDisposable {
            readonly string name, top;
            static readonly FileSystemAccessRule Rule=new FileSystemAccessRule(new SecurityIdentifier(WellKnownSidType.WorldSid,null),FileSystemRights.ListDirectory,AccessControlType.Deny);
            static void Change(string folder,Action<DirectorySecurity> change) { var info=new DirectoryInfo(folder); var rules=info.GetAccessControl(); change(rules); info.SetAccessControl(rules); }
            /// `under` is searched for it at the end: it may have been moved.
            internal Closed(string folder,string under) {
                name=Path.GetFileName(folder); top=under; Change(folder,x=>x.AddAccessRule(Rule));
                bool read=true; try { Directory.GetDirectories(folder); } catch(UnauthorizedAccessException) { read=false; }
                Require(!read,"the test could not close a folder");
            }
            public void Dispose() {
                foreach(string d in Directory.EnumerateDirectories(top,name,new EnumerationOptions { RecurseSubdirectories=true, IgnoreInaccessible=true, AttributesToSkip=0 }).ToList()) Change(d,x=>x.RemoveAccessRule(Rule));
            }
        }
        internal static void Junction(string link,string target) {
            using(var made=System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo("cmd.exe","/c mklink /J \""+SaveSearch.AnyLength(link)+"\" \""+SaveSearch.AnyLength(target)+"\"") { UseShellExecute=false, CreateNoWindow=true, RedirectStandardOutput=true })) made.WaitForExit();
            Require((File.GetAttributes(link) & FileAttributes.ReparsePoint)!=0,"the test could not make a link");
        }
        /// The title folder as a launcher killed at `step` of a copy leaves it.
        static string Dead(Case c,string step) {
            string dead=Path.Combine(Path.GetDirectoryName(Path.GetDirectoryName(c.Own)),"dead");
            SaveSearch.CopyStep=s=>{ if(s==step) Clone(c.Own,dead); };
            try { c.Copy(); } finally { SaveSearch.CopyStep=null; }
            return Path.Combine(dead,SaveSearch.Title);
        }
        static string Play(string title,string label,int slot=9) { return SaveSamples.Write(title,"SARC"+slot.ToString("0000"),1,SaveSamples.Header(label,60,slot,Day.AddDays(1))); }
        static void PlayStorage(string title,string text) { Directory.CreateDirectory(Path.Combine(title,"storage")); File.WriteAllText(Path.Combine(title,"storage","profile.bin"),text); }
        static List<SaveSet> Listed(string title) { return SaveSearch.SetsIn(Path.GetDirectoryName(title),"Liveleek","test",SaveSearch.Title,true).Where(s=>s.Backup!=null).ToList(); }
        /// The backup that holds a save of this name, as the list shows it.
        static SaveSet Kept(string title,string label) { return Listed(title).FirstOrDefault(b=>b.Slots.Any(s=>s.Label==label)); }
        static string StorageIn(SaveSet set) {
            if(set==null) return "no backup";
            string file=Path.Combine(set.Storage,"profile.bin"); return File.Exists(file) ? File.ReadAllText(file) : Directory.Exists(set.Storage) ? "none" : "no folder";
        }

        /// One folder of what was played since cannot be read: all of it is kept.
        static void UnreadPlayed(string root) {
            var c=new Case(root); string before=Tree(c.Title), title=Dead(c,"moved storage"), at=Path.GetDirectoryName(title);
            string shut=Path.GetDirectoryName(Play(title,"Locked Away",1)); Play(title,"Wrong Turn");
            string said="not put back"; using(new Closed(shut,at)) try { said=SaveSearch.Mend(title,Now.AddMinutes(1)); } catch(Exception e) when(e is IOException || e is UnauthorizedAccessException) { said=e.Message; }
            var kept=Kept(title,"Wrong Turn");
            Require(kept!=null && kept.Slots.Count==2 && said.Contains(Path.GetFileName(kept.Saves)),"what was played since is gone because a part of it could not be read, or it is not said where it is: "+said);
            Require(Tree(title,"saves-backup-","storage-backup-")==before && SaveSearch.CutShort(title)==null,"the pair of before did not come back whole");
        }
        /// Liveleek's own storage cannot be read, and the other build has none: no "there was none".
        static void UnreadOwnStorage(string root) {
            var c=new Case(root,true,false); string sub=Path.Combine(c.Title,"storage","a");
            Directory.CreateDirectory(sub); File.Move(Path.Combine(c.Title,"storage","profile.bin"),Path.Combine(sub,"profile.bin"));
            string before=Tree(c.Own), told; var source=c.Source;
            using(new Closed(sub,c.Own)) told=Refusal("saves were copied though Liveleek's own storage folder could not be read",()=>SaveSearch.Copy(source,c.Title,Now));
            Require(told.Contains("could be read") && told.Contains(Path.Combine(c.Title,"storage")) && Tree(c.Own)==before,"a storage folder that cannot be read: "+told);
            c.Copy();
            Require(Listed(c.Title).Single().HasStorage,"the backup has no copy of the storage folder that stayed in use");
        }
        /// The same on the other side: not "that build has no storage folder".
        static void UnreadSource(string root) {
            var c=new Case(root); string sub=Path.Combine(c.Other,SaveSearch.Title,"storage","a"), before=Tree(c.Own);
            Directory.CreateDirectory(sub); File.Move(Path.Combine(c.Other,SaveSearch.Title,"storage","profile.bin"),Path.Combine(sub,"profile.bin"));
            using(new Closed(sub,c.Other)) {
                var seen=c.Source;
                Require(seen.HasStorage && seen.Note.Contains("could not be read"),"a storage folder that cannot be read is shown as missing: "+seen.Note);
                Refusal("saves were copied without the storage folder that could not be read",()=>SaveSearch.Copy(seen,c.Title,Now));
            }
            Require(Tree(c.Own)==before,"a source that cannot be read changed Liveleek's data");
        }
        static Case NoSaves(string root,bool otherStorage) { var c=new Case(root,true,otherStorage); Directory.Delete(Path.Combine(c.Title,"saves"),true); return c; }
        /// Liveleek has a storage folder and no saves: a copy keeps it, the list shows it, and it goes back.
        static void StorageAlone(string root) {
            foreach(bool other in new[]{ true, false }) {
                var c=NoSaves(root,other); string said=c.Copy(), what=other ? "" : " (the other build has none)";
                var kept=Listed(c.Title);
                Require(kept.Count==1 && StorageIn(kept[0])=="own storage" && kept[0].Note.Contains("no saves then") && said.Contains("storage-backup-20261222-090807"),"a storage folder without saves is not kept, listed and named"+what+": "+said);
                PlayStorage(c.Title,"played since");
                SaveSearch.Copy(kept[0],c.Title,Now.AddMinutes(1));
                Require(Label(c.Title)=="nothing" && StorageOf(c.Title)=="own storage","a storage folder without saves does not come back"+what);
                Require(StorageIn(Kept(c.Title,"Harbour Run"))=="played since","what it replaced is not kept as a pair"+what);
            }
        }
        static void StorageAloneCut(string root) {
            foreach(bool other in new[]{ true, false }) foreach(string step in Steps.Where(s=>s!="copied "+(other ? "own-storage" : "storage"))) {
                var c=NoSaves(root,other); string before=Tree(c.Title), title=Dead(c,step), what="without saves of its own, killed at \""+step+"\": ";
                bool cut=SaveSearch.CutShort(title)!=null;
                Require(cut==(other && (step=="moved storage" || step=="placed saves")),what+"the start is "+(cut ? "" : "not ")+"refused");
                if(cut) { SaveSearch.Mend(title,Now.AddMinutes(1)); Require(Tree(title)==before,what+"the storage folder did not come back"); }
                SaveSearch.Copy(c.Source,title,Now.AddMinutes(2));
                Require(Label(title)=="Harbour Run 2" && Listed(title).Any(b=>StorageIn(b)=="own storage") && Work(title).Length==0,what+"the copy made again");
            }
        }
        /// The other build saves again between the copying of its two halves, or after both.
        static void TornSource(string root) {
            foreach(string step in new[]{ "saves done","copied storage" }) {
                var c=new Case(root); string before=Tree(c.Own), there=Path.Combine(c.Other,SaveSearch.Title), told;
                SaveSearch.CopyStep=s=>{ if(s==step || s=="copied storage") Play(there,"Later Mission",7); if(s=="saves done" && s==step) PlayStorage(there,"later storage"); };
                try { told=Refusal("the saves of one moment were taken with the storage folder of another",()=>c.Copy()); } finally { SaveSearch.CopyStep=null; }
                Require(told.Contains("changed while") && Tree(c.Own)==before,"a source that changed between its halves: "+told);
                c.Copy(); Require(Label(c.Title)=="Later Mission 3","the copy after that");
            }
        }
        /// The source is itself a folder where a copy was cut short.
        static void CutSource(string root) {
            var c=new Case(root); string title=Dead(new Case(root),"placed saves"), before=Tree(c.Own), was=Tree(title);
            foreach(var set in SaveSearch.SetsIn(Path.GetDirectoryName(title),"Liveleek (another copy)","test",SaveSearch.Title,true))
                Require(Refusal("half a copy was copied ("+Path.GetFileName(set.Folder)+")",()=>SaveSearch.Copy(set,c.Title,Now)).Contains("cut short"),"half a copy: the refusal does not say why");
            Require(Tree(c.Own)==before && Tree(title)==was,"a refused copy changed something");
            SaveSearch.Mend(title,Now.AddMinutes(1));
            SaveSearch.Copy(SaveSearch.SetsIn(Path.GetDirectoryName(title),"x","test",SaveSearch.Title).Single(),c.Title,Now);
            Require(Label(c.Title)=="First Light 1","the copy once that folder was put right");
        }
        /// Whether a copy was cut short cannot be read: no start, and nothing is done.
        static void MarkerHeld(string root) {
            string title=Dead(new Case(root),"moved storage"), before=Tree(title);
            using(new FileStream(Path.Combine(Work(title).Single(),"moving"),FileMode.Open,FileAccess.ReadWrite,FileShare.None)) {
                string told=SaveSearch.CutShort(title);
                Require(told!=null && told.Contains("could not be read"),"the game may start though it is not known whether its saves are in place: "+told);
                Refusal("something was put back though the marker could not be read",()=>SaveSearch.Mend(title,Now.AddMinutes(1)));
            }
            Require(Tree(title)==before,"a marker that could not be read: something changed");
            SaveSearch.Mend(title,Now.AddMinutes(1)); Require(Label(title)=="First Light 1","put back once it can be read");
        }
        /// The clock was set back between the copy and the game.
        static void ClockBack(string root) {
            var c=new Case(root); string title=Dead(c,"placed saves"), played=Play(title,"Wrong Turn");
            foreach(string f in Directory.GetFiles(played)) File.SetLastWriteTimeUtc(f,DateTime.UtcNow.AddHours(-3));
            SaveSearch.Mend(title,Now.AddMinutes(1));
            Require(Label(title)=="First Light 1" && StorageOf(title)=="own storage" && Kept(title,"Wrong Turn")!=null,"what was played with the clock set back is gone");
            Require(StorageIn(Kept(title,"Wrong Turn"))=="none","it is not said that those saves had no storage folder");
        }
        /// The storage folder stayed in use, and a game wrote to it before the copy was taken back.
        static void StorageWritten(string root) {
            var c=new Case(root,true,false); string before=Tree(c.Title), title=Dead(c,"moved saves");
            Play(title,"Wrong Turn"); PlayStorage(title,"played since");
            SaveSearch.Mend(title,Now.AddMinutes(1));
            Require(Tree(title,"saves-backup-","storage-backup-")==before,"Liveleek's own saves came back with a storage folder that was written since: "+StorageOf(title));
            Require(StorageIn(Kept(title,"Wrong Turn"))=="played since","what was played since is not kept as a pair");
        }
        /// There was no storage folder, and a game made one: it does not stay with Liveleek's own saves,
        /// also when the marker's text was lost.
        static void StorageNew(string root) {
            foreach(bool lost in new[]{ false, true }) foreach(string step in new[]{ "moved saves","placed saves" }) {
                var c=new Case(root,false); string title=Dead(c,step);
                Play(title,"Wrong Turn"); PlayStorage(title,"played since");
                if(lost) File.WriteAllBytes(Path.Combine(Work(title).Single(),"moving"),new byte[24]);
                SaveSearch.Mend(title,Now.AddMinutes(1));
                Require(Label(title)=="First Light 1" && StorageOf(title)=="none" && StorageIn(Kept(title,"Wrong Turn"))=="played since","killed at \""+step+"\": a storage folder made since stays with saves it does not belong to");
            }
            // Its text lost before the storage folder was moved: that one is Liveleek's own.
            foreach(string step in new[]{ "moved saves","moved storage","placed saves" }) {
                var c=new Case(root); string title=Dead(c,step);
                Play(title,"Wrong Turn"); if(step!="moved saves") PlayStorage(title,"played since");
                File.WriteAllBytes(Path.Combine(Work(title).Single(),"moving"),new byte[24]);
                SaveSearch.Mend(title,Now.AddMinutes(1));
                Require(Label(title)=="First Light 1" && StorageOf(title)=="own storage" && Kept(title,"Wrong Turn")!=null,"killed at \""+step+"\", the marker's text lost: "+Label(title)+", "+StorageOf(title));
            }
        }
        /// Put back in two tries: the played saves and their storage stay one set.
        static void TwoTries(string root) {
            foreach(string part in new[]{ "saves","storage" }) {
                var c=new Case(root); string title=Dead(c,"moved storage");
                Play(title,"Wrong Turn"); PlayStorage(title,"played since");
                using(Held(Directory.EnumerateFiles(Path.Combine(title,part),"*",SearchOption.AllDirectories).First())) Refusal("folders in use were moved",()=>SaveSearch.Mend(title,Now.AddMinutes(1)));
                Require(SaveSearch.CutShort(title)!=null,"half a put back counts as whole");
                SaveSearch.Mend(title,Now.AddMinutes(2));
                Require(Label(title)=="First Light 1" && StorageOf(title)=="own storage" && StorageIn(Kept(title,"Wrong Turn"))=="played since","put back in two tries (the "+part+" were held): the played saves were parted from their storage folder");
            }
        }
        /// Only folders a copy made are cleared away.
        static void OthersWork(string root) {
            var c=new Case(root); string mine=Path.Combine(c.Title,"import-old build.tmp"), inside=Path.Combine(c.Title,"import-20261201-101010-dead.tmp","data");
            SaveSamples.Build(Path.Combine(mine,"data"),SaveSearch.Title,Day,("Open Road",9.0)); SaveSamples.Build(inside,SaveSearch.Title,Day,("Paper Trail",9.0));
            string before=Tree(mine), was=Tree(c.Own);
            Refusal("saves were copied out of a folder that is about to be removed",()=>SaveSearch.Copy(SaveSearch.SetsIn(inside,"x","test",SaveSearch.Title).Single(),c.Title,Now));
            Require(Tree(c.Own)==was,"a refused copy removed its source");
            SaveSearch.Copy(SaveSearch.SetsIn(Path.Combine(mine,"data"),"x","test",SaveSearch.Title).Single(),c.Title,Now);
            Require(Label(c.Title)=="Open Road 1" && Tree(mine)==before,"a folder that no copy made was removed");
        }
        /// A link that leads nowhere hides no other save, and is named when it stops a copy.
        static void DeadLink(string root) {
            var c=new Case(root); string gone=Path.Combine(Path.GetDirectoryName(c.Own),"gone"), link=Path.Combine(c.Title,"saves","old");
            Directory.CreateDirectory(gone); Junction(link,gone); Directory.Delete(gone);
            try {
                Require(SaveSearch.ReadSlots(c.Title).Any(s=>s.Label=="First Light"),"a link that leads nowhere hides every save");
                c.Copy();
                var kept=Kept(c.Title,"First Light");
                Require(kept!=null,"a backup with a link that leads nowhere is not listed");
                string told=Refusal("a backup that cannot be read whole was put back",()=>SaveSearch.Copy(kept,c.Title,Now.AddMinutes(1)));
                Require(told.Contains("remove the link") && Label(c.Title)=="Harbour Run 2" && StorageOf(c.Title)=="inert test storage" && Listed(c.Title).Count==1 && Work(c.Title).Length==0,"a link that leads nowhere: "+told);
                Directory.Delete(Path.Combine(kept.Saves,"old"));
                SaveSearch.Copy(kept,c.Title,Now.AddMinutes(1)); Require(Label(c.Title)=="First Light 1","put back once the link is gone");
                // The only thing in Liveleek's own storage folder: that is not "no storage folder".
                var s=new Case(root,true,false); string at=Path.Combine(s.Title,"storage"), away=Path.Combine(root,"away"); File.Delete(Path.Combine(at,"profile.bin"));
                Directory.CreateDirectory(away); Junction(Path.Combine(at,"far"),away); Directory.Delete(away);
                try { Refusal("a storage folder that leads nowhere was called empty",()=>s.Copy()); Require(Label(s.Title)=="First Light 1" && Work(s.Title).Length==0,"a refused copy changed something"); }
                finally { Directory.Delete(Path.Combine(at,"far")); }
            } finally { foreach(string d in Directory.GetDirectories(c.Title,"saves*").Select(d=>Path.Combine(d,"old"))) try { Directory.Delete(d); } catch(IOException) { } }
        }
        static void Order(string root) {
            var c=new Case(root); for(int i=0;i<12;i++) c.Copy();
            var all=SaveSearch.Backups(c.Title);
            Require(all.Count==12 && all[0].Folder.EndsWith("-12") && all[3].Folder.EndsWith("-9") && all[11].Folder.EndsWith("090807") && FirstLight(all[11].Saves),"backups of one second are not listed newest first");
        }

        /// A put back that is itself ended at any point, with the marker's text there or lost with the
        /// power: the next one brings everything home and says no more than that, and what is home already
        /// stays there, also once it was played.
        static void BackCut(string root) {
            // Those of all the combinations that went wrong before, each in its own way.
            int points=0, n=0;
            foreach(var (lost,since,step,mine,own,theirs) in new[]{
                (true,false,"paired",true,false,true), (true,false,"moved saves",true,false,true), (true,false,"moved storage",true,true,true), (true,true,"moved saves",true,true,false),
                (true,true,"placed saves",true,true,true), (true,true,"placed saves",false,false,true), (false,true,"placed saves",false,true,true) })
                points+=BackCutAt(Path.Combine(root,"b"+n++),lost,since,step,mine,own,theirs);
            Require(points>25,"only "+points+" places where a put back can end");
        }
        /// `mine`, `own`: Liveleek had saves, a storage folder; `theirs`: the other build has one. `then`:
        /// the text is lost only when the put back is ended; `both`: that of `later` with it.
        internal static int BackCutAt(string at,bool lost,bool since,string step,bool mine,bool own,bool theirs,bool then=false,bool both=false) {
            var c=new Case(at,own,theirs); if(!mine) Directory.Delete(Path.Combine(c.Title,"saves"),true);
            Func<string,string> pair=t=>Tree(Path.Combine(t,"saves"))+"|"+Tree(Path.Combine(t,"storage"));
            string before=pair(c.Title), title=Dead(c,step), what=(lost ? "the marker's text lost, " : then ? "the marker's text lost with the put back, " : "")+(since ? "played since, " : "")+(mine ? "saves" : "no saves")+(own ? " and storage" : "")+" of its own, "+(theirs ? "with" : "without")+" the other's storage, cut at \""+step+"\"";
            Action lose=()=>{ if(lost) File.WriteAllBytes(Path.Combine(Work(title).Single(),"moving"),new byte[24]); };
            if(SaveSearch.Unfinished(title)==null) {
                if(pair(title)==before) { lose(); Require(SaveSearch.CutShort(title)==null,what+": nothing was moved, and the start is refused"); }
                Directory.Delete(at,true); return 0;
            }
            // Before it is moved, the storage folder is still Liveleek's own.
            bool wrote=since && !(step=="moved saves" && own && theirs);
            if(since) { Play(title,"Wrong Turn"); if(wrote) PlayStorage(title,"played since"); }
            lose();
            var left=new List<string>();
            SaveSearch.CopyStep=s=>{ if(s!="putting back") return; string twin=Path.Combine(at,"k"+left.Count); Clone(Path.GetDirectoryName(title),twin); left.Add(Path.Combine(twin,SaveSearch.Title)); if(then) File.WriteAllBytes(Path.Combine(Work(left[^1]).Single(),"moving"),new byte[24]); if(both && File.Exists(Path.Combine(Work(left[^1]).Single(),"later"))) File.WriteAllBytes(Path.Combine(Work(left[^1]).Single(),"later"),new byte[15]); };
            try { SaveSearch.Mend(title,Now.AddMinutes(1)); } finally { SaveSearch.CopyStep=null; }
            Require(pair(title)==before,what+": not put back");
            for(int k=0;k<left.Count;k++) {
                string cut=left[k], where=what+", put back ended at "+(k+1)+" of "+left.Count;
                // The start is allowed only on the pair of before; what is played then is Liveleek's own.
                if(SaveSearch.CutShort(cut)==null) {
                    Require(pair(cut)==before,where+": the game may start on something else");
                    string twin=Path.Combine(at,"p"+k), on=Path.Combine(twin,SaveSearch.Title); Clone(Path.GetDirectoryName(cut),twin);
                    Play(on,"Later On",7); PlayStorage(on,"later on"); string now=pair(on);
                    Require(SaveSearch.CutShort(on)==null,where+": playing on made it a copy cut short");
                    SaveSearch.Mend(on,Now.AddMinutes(2)); Require(pair(on)==now,where+": what was played after that was moved away");
                }
                string said=SaveSearch.Mend(cut,Now.AddMinutes(2));
                Require(pair(cut)==before && SaveSearch.CutShort(cut)==null && Work(cut).Length==0,where+": the next put back says \""+said+"\", and in place is "+Label(cut)+", "+StorageOf(cut)+" ["+String.Join(", ",Directory.GetDirectories(cut).Select(Path.GetFileName))+"]");
                if(since) Require(Kept(cut,"Wrong Turn")!=null && (!wrote || Directory.EnumerateFiles(cut,"profile.bin",SearchOption.AllDirectories).Any(f=>File.ReadAllText(f)=="played since")),where+": what was played since is gone");
            }
            Directory.Delete(at,true); return left.Count;
        }
        /// A marker that cannot be removed keeps the new parts it speaks of beside it.
        static void MarkerStays(string root) {
            var c=new Case(root,false); Directory.Delete(Path.Combine(c.Title,"saves"),true); string title=Dead(c,"placed saves"), work=Work(title).Single();
            using(new FileStream(Path.Combine(work,"moving"),FileMode.Open,FileAccess.Read,FileShare.ReadWrite))
            using(new FileStream(Directory.EnumerateFiles(Path.Combine(work,"storage"),"*",SearchOption.AllDirectories).First(),FileMode.Open,FileAccess.Read,FileShare.ReadWrite))
                SaveSearch.Mend(title,Now.AddMinutes(1));
            Require(SaveSearch.CutShort(title)==null,"a put back whose work folder stayed is not done");
            Play(title,"Later On",7); string now=Tree(Path.Combine(title,"saves"));
            Require(SaveSearch.CutShort(title)==null,"what was played after a put back counts as a copy cut short"); SaveSearch.Mend(title,Now.AddMinutes(2));
            Require(Tree(Path.Combine(title,"saves"))==now && Work(title).Length==0,"what was played after a put back was moved away");
        }
        /// Links on a path longer than Windows takes in its plain form are followed like any other.
        static void FarDown(string root) {
            var c=new Case(root); string deep=Path.Combine(root,String.Join("\\",Enumerable.Repeat(new string('d',60),5))), link=Path.Combine(deep,"own"); Directory.CreateDirectory(deep);
            Require(link.Length>300,"the path is not long enough"); Require(SaveSearch.Final(Path.Combine(deep,"not there"))==Path.Combine(SaveSearch.Final(root),Path.GetRelativePath(root,deep),"not there"),"a long path without a link is changed");
            Junction(link,Path.GetDirectoryName(c.Source.Folder));
            Require(SaveSearch.Same(SaveSearch.Final(Path.Combine(link,SaveSearch.Title)),SaveSearch.Final(c.Source.Folder)),"a link far down is not followed: "+SaveSearch.Final(link));
            string was=Tree(c.Source.Folder), said=Refusal("saves were copied onto themselves",()=>SaveSearch.Copy(c.Source,Path.Combine(link,SaveSearch.Title),Now));
            Require(said.Contains("already uses") && Tree(c.Source.Folder)==was,"the saves already in use, through a link far down: "+said);
            // The other way round: a path that is short, to a folder far down.
            string far=Path.Combine(deep,"far"), near=Path.Combine(root,"near"); Directory.CreateDirectory(far); Junction(near,far);
            Require(SaveSearch.Same(SaveSearch.Final(near),SaveSearch.Final(far)) && SaveSearch.Final(near).Length>300,"a folder far down behind a link: "+SaveSearch.Final(near));
            Directory.Delete(link); Directory.Delete(near);
        }

        // ---- the window ------------------------------------------------------------------------

        /// The same through the page's requests, with an install of its own whose data folder is
        /// not the usual one.
        internal static void Window(string root) {
            root=Path.Combine(root,"saves-window");
            string pc=Path.Combine(root,"pc"), drive=Path.Combine(pc,"drive"), local=Path.Combine(pc,"AppData","Local"), custom=Path.Combine(root,"my saves"), own=Path.Combine(custom,SaveSearch.Title);
            string victory=Path.Combine(local,"victory","data"), vodka=Path.Combine(drive,"Games","Vodka","data"), byHand=Path.Combine(root,"usb","Somewhere","data");
            var install=new Install(Path.Combine(root,"Liveleek")); Directory.CreateDirectory(install.Root);
            var profile=new Profile { Data=custom }; install.Save(profile);
            SaveSamples.Build(custom,SaveSearch.Title,Day.AddDays(-30),("First Light",4.0));
            SaveSamples.Build(victory,SaveSearch.Title,Day,("Harbour Run",52.47),("Night Shift",37.62));
            SaveSamples.Build(vodka,SaveSearch.Title,Day.AddDays(-2),("Night Shift",41.0)); File.WriteAllText(Path.Combine(Path.GetDirectoryName(vodka),"vodka.exe"),"inert test file");
            SaveSamples.Build(byHand,SaveSearch.Title,Day.AddDays(-3),("Open Road",12.0));
            var names=SaveSearch.ProcessNames; string running="explorer";
            SaveSearch.ProcessNames=()=>new HashSet<string>(StringComparer.OrdinalIgnoreCase) { running };
            try {
                using(var host=new Launcher(install,profile,"Test",true)) {
                    host.StartWeb(new UiState { Tour=UiState.TourNow },false,x=>{ }); host.SavesRoots=new[]{drive}; host.SavesAppData=new[]{ local };
                    JsonElement Ask(object request)=>JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(request)));
                    JsonElement View()=>Ask(new {kind="poll"}).GetProperty("saves");
                    JsonElement Until(Func<JsonElement,bool> ready) {
                        for(var end=DateTime.UtcNow.AddSeconds(30);DateTime.UtcNow<end;Thread.Sleep(10)) { Application.DoEvents(); var now=View(); if(ready(now)) return now; }
                        throw new Exception("Saves: the window did not get there.");
                    }
                    JsonElement Settled()=>Until(s=>!s.GetProperty("searching").GetBoolean());
                    JsonElement[] Sets(JsonElement saves)=>saves.GetProperty("sets").EnumerateArray().ToArray();
                    string Text(JsonElement x,string name)=>x.TryGetProperty(name,out var v) && v.ValueKind==JsonValueKind.String ? v.GetString() : null;
                    JsonElement Of(string data)=>Sets(View()).Single(s=>Text(s,"folder")==Path.Combine(data,SaveSearch.Title));
                    JsonElement Do(string action,string data,string last=null)=>Ask(new {kind="saves",action,id=Text(Of(data),"id"),last});
                    JsonElement Fine(JsonElement answer) { Require(!answer.GetProperty("failed").GetBoolean(),"refused: "+Text(answer,"message")); return answer.GetProperty("saves"); }
                    string No(JsonElement answer,string what) { Require(answer.GetProperty("failed").GetBoolean(),what); return Text(answer,"message"); }
                    string Used()=>install.Data(install.Read());
                    // The box and the Save button of a row on Game files.
                    (int Box,int Save) DataRow() {
                        int box=-1, save=-1;
                        foreach(var row in Rows(Ask(new {kind="poll"}).GetProperty("tree"))) {
                            var nodes=row.SelectMany(cell=>Nodes(cell.GetProperty("node"))).ToList();
                            if(!nodes.Any(n=>Text(n,"text")=="Saves and settings")) continue;
                            foreach(var n in nodes) { if(Text(n,"type")=="text") box=n.GetProperty("id").GetInt32(); if(Text(n,"type")=="button" && Text(n,"text")=="Save") save=n.GetProperty("id").GetInt32(); }
                        }
                        Require(box>=0 && save>=0,"Game files has no row for the data folder");
                        return (box,save);
                    }

                    Ask(new {kind="navigate",page="Files"}); Ask(new {kind="saves",action="open"});
                    var shown=Settled();
                    Require(Sets(shown).Length==3 && Text(shown,"home")==custom && Text(shown,"destination")==own && !shown.GetProperty("elsewhere").GetBoolean(),"the window does not start with the folder the profile names");
                    host.SavesAdd(byHand);
                    Require(Sets(View()).Length==4,"a folder chosen by hand is not listed");
                    // Nothing while any runtime is open, whoever started it.
                    string before=Tree(root,"Liveleek\\");
                    running="larp";
                    foreach(string act in new[]{ "copy","use" }) Require(No(Do(act,victory),act+" while the game runs").Contains("larp.exe"),"a game started elsewhere is not named");
                    running="explorer";
                    Require(Used()==custom && Tree(root,"Liveleek\\")==before,"a refused request changed something");

                    // In place: the folder of before is remembered on the disk, and nothing is written anywhere else.
                    var used=Fine(Do("use",victory));
                    Require(Used()==victory && install.Read().DataBeforeUse==custom && used.GetProperty("elsewhere").GetBoolean() && Text(used,"home")==custom && Text(used,"destination")==own && Tree(root,"Liveleek\\")==before,"using a folder in place does not remember the one before");
                    Require(Of(victory).GetProperty("own").GetBoolean() && Text(Of(victory),"build").StartsWith("VIctory") && Of(custom).GetProperty("home").GetBoolean() && Sets(used).Length==4,"the folder in use, or a folder added by hand, is not listed any more");
                    // Save on Game files without a change does not make that build's folder Liveleek's own.
                    Ask(new {kind="click",id=DataRow().Save});
                    Require(Used()==victory && install.Read().DataBeforeUse==custom,"Save on Game files forgot Liveleek's own folder");
                    // From one build's folder to another's: still back to the first of all.
                    Fine(Do("use",vodka));
                    Require(Used()==vodka && install.Read().DataBeforeUse==custom,"the second folder used in place replaced the one to go back to");
                    // Copying while another build's folder is in use goes home, and Liveleek with it.
                    string others=Tree(pc), hand=Tree(byHand);
                    var copied=Fine(Do("copy",victory));
                    Require(Label(own)=="Harbour Run 2" && Tree(pc)==others && Tree(byHand)==hand && Used()==custom && install.Read().DataBeforeUse==null && Text(copied,"done").Contains("its own folder again"),"copying while another build's folder is in use: "+Text(copied,"done"));
                    Require(Sets(copied).Length==5 && Sets(copied).Count(s=>s.GetProperty("backup").GetBoolean())==1,"after a copy the list is not whole");
                    // The backup goes back from the same list.
                    var old=Sets(copied).Single(s=>s.GetProperty("backup").GetBoolean());
                    Require(!old.GetProperty("inPlace").GetBoolean() && Text(old,"build").Contains("backup from"),"a backup is not shown as one");
                    var back=Fine(Ask(new {kind="saves",action="copy",id=Text(old,"id"),last=Text(old,"last")}));
                    Require(Label(own)=="First Light 1" && Text(back,"done").StartsWith("Put back "),"a backup was not put back");

                    // Going back, and the refusal when there is nothing to go back from.
                    Fine(Do("use",victory)); Fine(Ask(new {kind="saves",action="own"}));
                    Require(Used()==custom && install.Read().DataBeforeUse==null,"going back does not lead to the folder of before");
                    No(Ask(new {kind="saves",action="own"}),"going back twice");
                    // liveleek.json cannot be written: neither the file nor what the launcher does next changes.
                    File.SetAttributes(install.Saved,FileAttributes.ReadOnly);
                    try { No(Do("use",victory),"using a folder with a profile that cannot be written"); } finally { File.SetAttributes(install.Saved,FileAttributes.Normal); }
                    Require(Used()==custom && install.Data(profile)==custom && profile.DataBeforeUse==null && !View().GetProperty("elsewhere").GetBoolean(),"a switch that was not saved is used all the same");
                    // The same after a copy: the copy stands, and it says what does not.
                    Fine(Do("use",vodka)); string half;
                    File.SetAttributes(install.Saved,FileAttributes.ReadOnly);
                    try { half=No(Do("copy",victory),"a copy with a profile that cannot be written"); } finally { File.SetAttributes(install.Saved,FileAttributes.Normal); }
                    Require(half.Contains("were copied") && half.Contains(vodka) && Label(own)=="Harbour Run 2" && install.Data(profile)==vodka && profile.DataBeforeUse==custom,"a copy whose switch was not saved: "+half);
                    // The folder used in place is gone (its drive was taken out): said, no start, and the way back works.
                    host.RefuseBrokenSaves();
                    Directory.Move(vodka,vodka+"-away");
                    var lost=Ask(new {kind="saves",action="open"}).GetProperty("saves");
                    Require(lost.GetProperty("lost").GetBoolean() && Text(lost,"used")==vodka,"a folder that is gone is not said to be");
                    Require(Refusal("the game may start on a folder that is gone",()=>host.RefuseBrokenSaves()).Contains(vodka) && !Directory.Exists(vodka),"a folder that is gone was made again");
                    Settled(); Fine(Ask(new {kind="saves",action="own"})); host.RefuseBrokenSaves();
                    Directory.Move(vodka+"-away",vodka);

                    // Played since the list was read: refused once, shown as it is, then taken.
                    Ask(new {kind="saves",action="search"}); Settled();
                    string seen=Text(Of(victory),"last");
                    SaveSamples.Write(Path.Combine(victory,SaveSearch.Title),"SARC0005",1,SaveSamples.Header("Paper Trail",60,5,Day.AddDays(1)));
                    Require(No(Do("copy",victory,seen),"saves that changed since they were shown were copied").Contains("changed") && Text(Of(victory),"last")!=seen,"saves that changed are not shown as they are now");
                    Fine(Do("copy",victory,Text(Of(victory),"last")));
                    Require(Label(own)=="Paper Trail 3","the saves as they are now");
                    // Opened again: the list says what is there now, without a new search.
                    Ask(new {kind="saves",action="close"});
                    SaveSamples.Write(Path.Combine(vodka,SaveSearch.Title),"SARC0006",1,SaveSamples.Header("Long Way Round",70,6,Day.AddDays(1)));
                    Require(!Ask(new {kind="saves",action="open"}).GetProperty("saves").GetProperty("searching").GetBoolean(),"opening the window again searched all the drives");
                    Until(s=>Sets(s).Any(x=>Text(x,"folder")==Path.Combine(vodka,SaveSearch.Title) && x.GetProperty("best").GetDouble()==70));
                    Require(Of(byHand).GetProperty("best").GetDouble()==12,"opening the window again forgot a folder added by hand");

                    // A copy cut short: seen in the window, no start, put back from there.
                    string backup=Path.Combine(own,"saves-backup-20991231-235959");
                    string work=Path.Combine(own,"import-20991231-235959-dead.tmp");
                    Directory.Move(Path.Combine(own,"saves"),backup); Directory.CreateDirectory(Path.Combine(work,"saves")); Directory.CreateDirectory(Path.Combine(work,"storage"));
                    File.WriteAllText(Path.Combine(work,"moving"),"20991231-235959\nsaves storage\nsaves storage\n");
                    Refusal("the game may start after a copy was cut short",()=>host.RefuseBrokenSaves());
                    var broken=Ask(new {kind="saves",action="open"}).GetProperty("saves");
                    Require(broken.GetProperty("unfinished").EnumerateArray().Single().GetString()==Path.GetFileName(backup) && Sets(broken).Any(s=>Text(s,"folder")==backup),"a copy cut short is not shown");
                    Require(!Sets(broken).Any(s=>s.GetProperty("own").GetBoolean()),"saves that are not in place are still shown as the ones in use");
                    // With another build's folder in use as well, mending leaves that choice alone.
                    Fine(Do("use",victory));
                    var mended=Fine(Ask(new {kind="saves",action="mend"}));
                    Require(mended.GetProperty("unfinished").ValueKind==JsonValueKind.Null && Label(own)=="Paper Trail 3" && Used()==victory && mended.GetProperty("elsewhere").GetBoolean(),"a copy cut short was not put right, or that changed the folder in use");
                    host.RefuseBrokenSaves();
                    // In place, that build's own game counts as well.
                    running="victory"; Require(Refusal("the game may start beside another one on the same folder",()=>host.RefuseBrokenSaves()).Contains("victory.exe"),"the other game is not named"); running="explorer";
                    // Advanced's "reset all" keeps the way back, and so does a launcher that knows only Advanced.
                    Ask(new {kind="catalog-reset"});
                    Require(install.Read().DataBeforeUse==custom && !System.Text.Json.JsonDocument.Parse(File.ReadAllText(install.Saved)).RootElement.TryGetProperty("DataBeforeUse",out _),"the folder to go back to is forgotten");
                    var elsewhere=install.Read(); elsewhere.Data="chosen in an older launcher";
                    Require(elsewhere.DataBeforeUse==null,"a folder chosen in an older launcher counts as another build's");
                    // A folder that could not be saved is not used.
                    var row=DataRow(); Ask(new {kind="set",id=row.Box,value="typo"});
                    File.SetAttributes(install.Saved,FileAttributes.ReadOnly);
                    try { No(Ask(new {kind="click",id=row.Save}),"a folder was saved into a profile that cannot be written"); } finally { File.SetAttributes(install.Saved,FileAttributes.Normal); }
                    Require(install.Data(profile)==victory && profile.DataBeforeUse==custom,"a folder that was not saved is used all the same");
                    Fine(Ask(new {kind="saves",action="own"}));

                    // Folders added by hand: read again by a new search as well, their backups included.
                    string kept=Path.Combine(byHand,SaveSearch.Title,"saves-backup-20261201-101010");
                    Clone(Path.Combine(byHand,SaveSearch.Title,"saves"),kept);
                    host.SavesAdd(byHand);
                    Require(Sets(View()).Any(s=>Text(s,"folder")==kept),"a backup in a folder added by hand is not listed");
                    SaveSamples.Write(Path.Combine(byHand,SaveSearch.Title),"SARC0007",1,SaveSamples.Header("Low Tide",60,7,Day.AddDays(2)));
                    Ask(new {kind="saves",action="search"});
                    Until(s=>Sets(s).Any(x=>Text(x,"folder")==Path.Combine(byHand,SaveSearch.Title) && x.GetProperty("best").GetDouble()==60)); Settled();
                    Ask(new {kind="saves",action="close"}); Ask(new {kind="saves",action="open"});
                    SaveSamples.Write(Path.Combine(byHand,SaveSearch.Title),"SARC0007",2,SaveSamples.Header("Low Tide",65,7,Day.AddDays(2)));
                    Ask(new {kind="saves",action="close"}); Ask(new {kind="saves",action="open"});
                    Until(s=>Of(byHand).GetProperty("best").GetDouble()==65);
                    Require(Sets(View()).Any(s=>Text(s,"folder")==kept && Text(s,"build").Contains("backup from")),"a backup in a folder added by hand is forgotten when the window opens again");
                    // Text typed on Game files outlives a copy that changes nothing there.
                    Ask(new {kind="navigate",page="Files"}); var typed=DataRow(); Ask(new {kind="set",id=typed.Box,value="half typed"});
                    Fine(Do("copy",vodka));
                    Require(DataRow().Box==typed.Box,"a copy drew Game files anew and lost what was typed");
                    Ask(new {kind="navigate",page="Files"});

                    // Another folder typed on Game files is Liveleek's own from then on.
                    Fine(Do("use",victory));
                    var files=DataRow(); Ask(new {kind="set",id=files.Box,value="data"}); Ask(new {kind="click",id=files.Save});
                    Require(install.Read().Data=="data" && install.Read().DataBeforeUse==null && !View().GetProperty("elsewhere").GetBoolean(),"a data folder chosen on Game files still counts as another build's");
                    // Never where the benchmark puts its copies, and removes them again: typed there, or used in place.
                    string run=Path.Combine(BenchmarkRun.Root(install),"run-20261222-101010","title"); SaveSamples.Build(run,SaveSearch.Title,Day,("In a run",12.0));
                    files=DataRow(); Ask(new {kind="set",id=files.Box,value=run});
                    Require(No(Ask(new {kind="click",id=files.Save}),"a benchmark's copy was taken for the data folder").Contains("benchmark") && install.Read().Data=="data","a benchmark's copy typed on Game files");
                    host.SavesAdd(run);
                    Require(No(Do("use",run),"a benchmark's copy is used in place").Contains("benchmark") && install.Read().Data=="data","a benchmark's copy used in place");
                    Directory.Delete(BenchmarkRun.Root(install),true); Ask(new {kind="navigate",page="Files"});
                    // Started again with a folder in place: it gets the name the search knows it by.
                    Fine(Do("use",victory));
                }
                var later=install.Read();
                using(var host=new Launcher(install,later,"Test",true)) {
                    host.StartWeb(new UiState { Tour=UiState.TourNow },false,x=>{ }); host.SavesRoots=new[]{drive}; host.SavesAppData=new[]{ local };
                    var view=JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(new {kind="saves",action="open"}))).GetProperty("saves");
                    for(var end=DateTime.UtcNow.AddSeconds(30);view.GetProperty("searching").GetBoolean() && DateTime.UtcNow<end;Thread.Sleep(10)) { Application.DoEvents(); view=JsonSerializer.SerializeToElement(host.WebDispatch(JsonSerializer.SerializeToElement(new {kind="poll"}))).GetProperty("saves"); }
                    Require(view.GetProperty("usedBy").GetString().StartsWith("VIctory"),"after a restart the folder in use has no name: "+view.GetProperty("usedBy").GetString());
                }
                foreach(var fault in WindowFaults) fault.Run(Path.Combine(root,fault.Name));
            } finally { SaveSearch.ProcessNames=names; }
        }
        /// What the check found in the window; each on an install of its own.
        internal static readonly (string Name,Action<string> Run)[] WindowFaults={ ("button",ButtonThere), ("own-gone",OwnGone), ("in-place-cut",InPlaceCut), ("unsure",NotKnown), ("own-never",OwnNever), ("other-window",OtherWindow) };
        /// Liveleek with a folder of its own and another build's, driven by the page's requests.
        sealed class Page : IDisposable {
            internal readonly string Custom, Own, Victory, Theirs; internal readonly Install Install; internal readonly Launcher Host;
            internal Page(string root) {
                Custom=Path.Combine(root,"my saves"); Own=Path.Combine(Custom,SaveSearch.Title); Victory=Path.Combine(root,"Local","victory","data"); Theirs=Path.Combine(Victory,SaveSearch.Title);
                string drive=Path.Combine(root,"drive"); Directory.CreateDirectory(drive);
                Install=new Install(Path.Combine(root,"Liveleek")); Directory.CreateDirectory(Install.Root); var profile=new Profile { Data=Custom }; Install.Save(profile);
                SaveSamples.Build(Custom,SaveSearch.Title,Day.AddDays(-30),("First Light",4.0)); SaveSamples.Build(Victory,SaveSearch.Title,Day,("Harbour Run",52.47));
                Host=new Launcher(Install,profile,"Test",true);
                Host.StartWeb(new UiState { Tour=UiState.TourNow },false,x=>{ }); Host.SavesRoots=new[]{ drive }; Host.SavesAppData=new[]{ Path.Combine(root,"Local") };
                Ask(new {kind="navigate",page="Files"}); Ask(new {kind="saves",action="open"}); Saves();
            }
            internal JsonElement Ask(object request) { return JsonSerializer.SerializeToElement(Host.WebDispatch(JsonSerializer.SerializeToElement(request))); }
            internal JsonElement Saves() {
                for(var end=DateTime.UtcNow.AddSeconds(30);DateTime.UtcNow<end;Thread.Sleep(10)) { Application.DoEvents(); var now=Ask(new {kind="poll"}).GetProperty("saves"); if(!now.GetProperty("searching").GetBoolean()) return now; }
                throw new Exception("Saves: the window did not get there.");
            }
            internal static string Text(JsonElement x,string name) { return x.TryGetProperty(name,out var v) && v.ValueKind==JsonValueKind.String ? v.GetString() : null; }
            internal static bool Is(JsonElement x,string name) { return x.TryGetProperty(name,out var v) && v.ValueKind==JsonValueKind.True; }
            /// The strip with the button that puts back is shown.
            internal static bool Strip(JsonElement saves) { return saves.GetProperty("unfinished").ValueKind==JsonValueKind.Array; }
            internal string Id(string title) { return Text(Saves().GetProperty("sets").EnumerateArray().Single(s=>Text(s,"folder")==title),"id"); }
            internal JsonElement Fine(object request) { var answer=Ask(request); Require(!answer.GetProperty("failed").GetBoolean(),"refused: "+Text(answer,"message")); return answer.GetProperty("saves"); }
            internal string No(string what,object request) { var answer=Ask(request); Require(answer.GetProperty("failed").GetBoolean(),what); return Text(answer,"message"); }
            internal bool Starts { get { try { Host.RefuseBrokenSaves(); return true; } catch(Exception e) when(e is InvalidOperationException || e is IOException) { return false; } } }
            public void Dispose() { Host.Dispose(); }
        }
        /// A message says "put it back from this window": the button is there at once, and still after a
        /// put back that failed.
        static void ButtonThere(string root) {
            using(var p=new Page(root)) {
                FileStream held=null; string id=p.Id(p.Theirs);
                SaveSearch.CopyStep=s=>{ if(s!="moved saves") return; held=Held(Blob(SaveSearch.Backups(p.Own)[0].Saves)); throw new IOException("made up"); };
                JsonElement answer; try { answer=p.Ask(new {kind="saves",action="copy",id}); } finally { SaveSearch.CopyStep=null; }
                using(held) {
                    Require(answer.GetProperty("failed").GetBoolean() && Page.Text(answer,"message").Contains("from this window") && Page.Strip(answer.GetProperty("saves")),"after a copy that could not be taken back the window has no button for it");
                    Require(!p.Saves().GetProperty("sets").EnumerateArray().Any(s=>s.GetProperty("own").GetBoolean()),"saves that are not in place are still shown as the ones in use");
                    p.No("saves held open were put back",new {kind="saves",action="mend"}); Require(Page.Strip(p.Saves()) && !p.Starts,"the button is gone after a put back that failed");
                }
                Require(!Page.Strip(p.Fine(new {kind="saves",action="mend"})) && Label(p.Own)=="First Light 1" && p.Starts,"put back from the window");
            }
        }
        /// Liveleek's own folder is gone while another build's is in use: told, and only on purpose.
        static void OwnGone(string root) {
            using(var p=new Page(root)) {
                Require(!Page.Is(p.Fine(new {kind="saves",action="use",id=p.Id(p.Theirs)}),"homeLost"),"Liveleek's own folder is said to be gone");
                Directory.Move(p.Custom,p.Custom+"-away");
                Require(p.No("went back to a folder that is not there",new {kind="saves",action="own"}).Contains(p.Custom) && p.Install.Read().DataBeforeUse==p.Custom,"the way back is forgotten");
                p.No("saves were copied to where Liveleek's own folder was",new {kind="saves",action="copy",id=p.Id(p.Theirs)});
                Require(Page.Is(p.Saves(),"homeLost") && !Directory.Exists(p.Custom),"the window does not say that Liveleek's own folder is gone, or it was made anew");
                // There again, it simply works; without it, only for someone who agreed to start anew.
                Directory.Move(p.Custom+"-away",p.Custom); p.Fine(new {kind="saves",action="own"}); Require(p.Starts && Label(p.Own)=="First Light 1","going back once the folder is there again");
                p.Fine(new {kind="saves",action="use",id=p.Id(p.Theirs)}); Directory.Move(p.Custom,p.Custom+"-away");
                Require(Page.Text(p.Fine(new {kind="saves",action="own",missing=true}),"done").Contains("starts from the beginning") && p.Install.Read().DataBeforeUse==null,"someone who agreed cannot go back");
            }
        }
        /// Someone who never started the game with Liveleek: its own folder was never made, so it is not gone.
        static void OwnNever(string root) {
            using(var p=new Page(Path.Combine(root,"new"))) {
                Directory.Delete(p.Custom,true); if(Directory.Exists(p.Install.Logs(new Profile()))) Directory.Delete(p.Install.Logs(new Profile()),true);
                var used=p.Fine(new {kind="saves",action="use",id=p.Id(p.Theirs)});
                Require(!Page.Is(used,"homeLost") && Page.Is(used,"homeNew") && !Page.Text(used,"done").Contains("own saves"),"a folder that was never made is said to be gone: "+Page.Text(used,"done"));
                // The first start, on the other build's folder, makes the logs; a restart and a reset forget nothing.
                Directory.CreateDirectory(p.Install.Logs(new Profile())); p.Ask(new {kind="catalog-reset"}); Require(p.Install.Read().DataNotYet && !Page.Is(p.Saves(),"homeLost") && p.Starts,"after the first start a folder that was never made is said to be gone");
                string done=Page.Text(p.Fine(new {kind="saves",action="own"}),"done");
                Require(done.Contains("starts from the beginning") && !done.Contains("not there") && !p.Install.Read().DataNotYet && p.Install.Read().DataBeforeUse==null,"going back to a folder that was never made: "+done);
                p.Fine(new {kind="saves",action="use",id=p.Id(p.Theirs)}); Require(Page.Is(p.Saves(),"homeLost"),"a player who has started the game is not told that Liveleek's own folder is gone");
            }
            using(var p=new Page(Path.Combine(root,"copies"))) {
                Directory.Delete(p.Custom,true); if(Directory.Exists(p.Install.Logs(new Profile()))) Directory.Delete(p.Install.Logs(new Profile()),true);
                p.Fine(new {kind="saves",action="use",id=p.Id(p.Theirs)}); p.Fine(new {kind="saves",action="copy",id=p.Id(p.Theirs)});
                Require(Label(p.Own)=="Harbour Run 1" && p.Starts && p.Install.Read().DataBeforeUse==null,"a new player's copy into a folder that was never made");
            }
        }
        /// Another launcher chose other saves meanwhile: a change refused here for that reason keeps that
        /// choice, and the next change does not undo it.
        static void OtherWindow(string root) {
            using(var p=new Page(Path.Combine(root,"use"))) {
                string id=p.Id(p.Theirs), chosen=Path.Combine(root,"chosen elsewhere"); var other=new Install(p.Install.Root); var theirs=other.Read(); theirs.Data=chosen; other.Save(theirs);
                Require(p.No("the other window's choice was overwritten",new {kind="saves",action="use",id})==Install.ChangedElsewhere,"the reason is not given");
                p.Ask(new {kind="catalog-reset"}); Require(p.Install.Read().Data==chosen,"a refused change undid the other window's choice of saves at the next save");
            }
            using(var p=new Page(Path.Combine(root,"copy"))) {
                string id=p.Id(p.Theirs); p.Fine(new {kind="saves",action="use",id}); string used=p.Install.Data(p.Install.Read());
                using(new FileStream(p.Install.Saved+".lock",FileMode.Create,FileAccess.ReadWrite,FileShare.None)) {
                    string said=p.No("saved while another window was saving",new {kind="saves",action="copy",id});
                    Require(said.Contains("were copied") && said.Contains(used) && Label(p.Own)=="Harbour Run 1","a copy that was made is said to have failed: "+said);
                }
                Require(p.Install.Read().DataBeforeUse==p.Custom,"the way back is forgotten after that"); p.Fine(new {kind="saves",action="own"}); Require(p.Starts && p.Install.Read().Data==p.Custom,"going back after that");
            }
        }
        /// Cuts a copy short between its first two moves. Returns the marker.
        static string CutHere(string title) {
            string work=Path.Combine(title,"import-20261201-101010-dead.tmp"), marker=Path.Combine(work,"moving");
            Directory.CreateDirectory(Path.Combine(work,"saves")); Directory.CreateDirectory(Path.Combine(work,"storage")); File.WriteAllText(marker,"20261201-101010\nsaves storage\nsaves storage\n");
            Directory.Move(Path.Combine(title,"saves"),Path.Combine(title,"saves-backup-20261201-101010")); return marker;
        }
        /// The folder used in place was cut short itself: Play says to put it back, and the window can.
        static void InPlaceCut(string root) {
            using(var p=new Page(root)) {
                p.Fine(new {kind="saves",action="use",id=p.Id(p.Theirs)});
                string own=Tree(p.Custom), theirs=Tree(p.Theirs); CutHere(p.Theirs);
                Require(!p.Starts,"the game may start on a folder in use that was cut short");
                var saves=p.Fine(new {kind="saves",action="open"});
                Require(Page.Strip(saves) && Page.Text(saves,"unfinishedIn")==p.Theirs && Page.Is(saves,"unfinishedElsewhere"),"the folder in use was cut short, and the window has no button for it");
                p.Fine(new {kind="saves",action="mend"});
                Require(p.Starts && Tree(p.Theirs)==theirs && Tree(p.Custom)==own && p.Install.Data(p.Install.Read())==p.Victory && !Page.Strip(p.Saves()),"the folder in use was not put back");
                // Both at once: one after the other.
                CutHere(p.Own); CutHere(p.Theirs); p.Fine(new {kind="saves",action="open"});
                Require(Page.Text(p.Fine(new {kind="saves",action="mend"}),"unfinishedIn")==p.Own && p.Starts,"the folder in use is not put back first, or the other is not shown after it");
                Require(!Page.Strip(p.Fine(new {kind="saves",action="mend"})) && Tree(p.Custom)==own,"Liveleek's own folder was not put back after it");
            }
        }
        /// Whether a copy was cut short cannot be read: the window says so.
        static void NotKnown(string root) {
            using(var p=new Page(root)) {
                using(new FileStream(CutHere(p.Own),FileMode.Open,FileAccess.ReadWrite,FileShare.None)) {
                    var saves=p.Fine(new {kind="saves",action="open"});
                    Require(!p.Starts && !Page.Strip(saves) && (Page.Text(saves,"unsure") ?? "").Contains("could not be read"),"a marker that cannot be read is not mentioned");
                }
                Require(Page.Strip(p.Fine(new {kind="saves",action="open"})),"the button once it can be read");
            }
        }
        static IEnumerable<JsonElement> Nodes(JsonElement node) {
            if(node.ValueKind!=JsonValueKind.Object) yield break;
            yield return node;
            if(node.TryGetProperty("children",out var children)) foreach(var c in children.EnumerateArray()) foreach(var n in Nodes(c)) yield return n;
            if(node.TryGetProperty("rows",out var rows) && rows.ValueKind==JsonValueKind.Array) foreach(var row in rows.EnumerateArray()) foreach(var cell in row.EnumerateArray()) foreach(var n in Nodes(cell.GetProperty("node"))) yield return n;
        }
        /// Every table row of a page, as its cells.
        static IEnumerable<JsonElement[]> Rows(JsonElement tree) {
            foreach(var node in Nodes(tree)) if(node.TryGetProperty("rows",out var rows) && rows.ValueKind==JsonValueKind.Array) foreach(var row in rows.EnumerateArray()) yield return row.EnumerateArray().ToArray();
        }
    }
}
