using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Threading;
using Microsoft.Win32.SafeHandles;

namespace Liveleek {
    /// One story save, as its own header describes it. A field the header does not prove is null.
    internal sealed class SaveSlot {
        public string Container;
        /// 0 to 14 for the hand-made slots, 15 for the autosave, -1 if the header does not say.
        public int Slot=-1;
        public bool Auto;
        /// The last mission, as the game's own load menu names the save.
        public string Label;
        /// Story completion in percent.
        public double? Story;
        public DateTime? SavedUtc;
        public long Bytes;
        /// Why a field above is missing.
        public string Problem;
        /// It is there, but the disk or another program did not let it be read. It may be anything.
        public bool Unread;
        public bool Newest;
        /// It lies where the runtime looks (saves\<its one user>\<service configuration>) and has a
        /// version the runtime would open.
        public bool Loads;
        /// In the layout before versions (a folder without ~<hash>). The runtime rewrites such a
        /// folder into the new layout as soon as it opens it.
        public bool OldLayout;
    }

    /// One build's saves: the folder that holds `saves` (and `storage`), or one backup a copy
    /// into Liveleek made.
    internal sealed class SaveSet {
        public string Id, Build, Found, Data, Folder, Note;
        /// Where its two folders are: <Folder>\saves and <Folder>\storage, except for a backup.
        public string Saves, Storage;
        /// Folder with every link on the way resolved, for telling whether two are the same.
        public string Real;
        /// Own: the set the game reads now. Home: the one in Liveleek's own data folder. Both are
        /// worked out by Mark whenever the list is shown, never kept from the search.
        public bool Own, Home, HasStorage, InPlace, Direct;
        /// The storage folder is there and could not be read to its end. HasStorage is true then:
        /// what cannot be read is never taken for empty.
        public bool StorageUnread;
        /// When the copy that moved these saves aside was made; null for anything but a backup.
        public DateTime? Backup;
        /// Which of the copies made in that second (saves-backup-<time>-2 is the second).
        public int BackupNumber;
        /// The runtime would find and open at least one of its saves.
        public bool Loads { get { return Backup!=null || Slots.Any(s=>s.Loads); } }
        public List<SaveSlot> Slots=new List<SaveSlot>();
        public DateTime? LastPlayedUtc { get { return Slots.Where(s=>s.SavedUtc!=null).Select(s=>s.SavedUtc).Max(); } }
    }

    /// Finds the saves other Larp builds left on this PC, reads how far each one is, and brings
    /// a chosen set into Liveleek (1.3.58). Everything found is only read; the two things that
    /// write are Copy (into Liveleek's own data folder, after moving what is there to a backup)
    /// and the profile's data folder setting for "use in place".
    ///
    /// Where builds keep their data was read from each build's own source or documentation in
    /// December 2026 (the fork's config.rs, launcher source or README; upstream's
    /// docs/setup-and-quickstart.md section 4 for Darner and VIctory). Nearly all share one
    /// rule: an environment variable, else `data` beside the install, else a folder under
    /// %LOCALAPPDATA% or %APPDATA%. So the search looks at the named folders, at every
    /// `<name>\data` under the three AppData folders, and for `data` folders beside installs
    /// on the fixed drives.
    ///
    /// The save layout is upstream's (crates/larp-hle/src/modules/xgamesave.rs), shared by every
    /// fork read: saves\<user>\<service configuration>\<Container>~<hash>\v<N>\{manifest,0,1},
    /// the highest complete v<N> being the save. Blob 0 begins with a 0x170-byte header that is
    /// not encrypted (the body is, and is never touched here):
    ///   0x00 "ASAV"   0x08 kind (1: a story save)   0x14 header size (0x170)
    ///   0x20 time saved, Unix seconds UTC            0x28 name, UTF-16, as the load menu shows it
    ///   0x154 the load menu's word: bits 24-18 hold story completion as min(127, round(1.27 x %))
    ///   0x158 story completion in percent, a float   0x15C slot (15: the autosave)
    /// Checked on seven real saves: the float and the word's story bits agreed on every one. A
    /// percentage is shown only when they agree; play time is in the encrypted body, so it is
    /// not shown at all.
    internal static class SaveSearch {
        internal const string Title="7952987A";
        const int HeaderSize=0x170;

        // ---- reading -------------------------------------------------------------------------

        /// A story save's header. Null if the bytes are not one; never throws on bad data.
        internal static SaveSlot ReadHeader(byte[] head,string container) {
            if(head==null || head.Length<HeaderSize || head[0]!='A' || head[1]!='S' || head[2]!='A' || head[3]!='V') return null;
            if(BitConverter.ToUInt32(head,8)!=1 || BitConverter.ToUInt32(head,0x14)!=HeaderSize) return null;
            var slot=new SaveSlot { Container=container };
            var problems=new List<string>();
            ulong seconds=BitConverter.ToUInt64(head,0x20);
            // Between the console's release and a little ahead of this PC's clock.
            if(seconds>=1577836800UL && seconds<=(ulong)DateTimeOffset.UtcNow.AddDays(2).ToUnixTimeSeconds())
                slot.SavedUtc=DateTimeOffset.FromUnixTimeSeconds((long)seconds).UtcDateTime;
            else problems.Add("no usable date");
            string name=Encoding.Unicode.GetString(head,0x28,0x100);
            int end=name.IndexOf('\0');
            if(end>=0) name=name.Substring(0,end);
            name=name.Trim();
            uint index=BitConverter.ToUInt32(head,0x15C);
            if(index<=15) slot.Slot=(int)index;
            slot.Auto=index==15 || container.StartsWith("SARC0015",StringComparison.OrdinalIgnoreCase);
            const string auto="(Autosave)";
            if(name.StartsWith(auto,StringComparison.OrdinalIgnoreCase)) name=name.Substring(auto.Length).Trim();
            if(name.Length>0 && name.All(c=>!Char.IsControl(c))) slot.Label=name; else problems.Add("no mission name");
            float story=BitConverter.ToSingle(head,0x158);
            uint word=BitConverter.ToUInt32(head,0x154);
            bool sane=!Single.IsNaN(story) && story>=0 && story<=100;
            // The two places the header keeps it must agree, or neither is believed.
            if(sane && Math.Min(127,(int)Math.Round(1.27*story,MidpointRounding.AwayFromZero))==(int)((word>>18) & 0x7F)) slot.Story=Math.Round(story,1);
            else problems.Add("progress not readable");
            if(problems.Count>0) slot.Problem=String.Join(", ",problems);
            return slot;
        }

        static byte[] Read(string file,int most) {
            using(var stream=new FileStream(file,FileMode.Open,FileAccess.Read,FileShare.ReadWrite|FileShare.Delete)) {
                var bytes=new byte[(int)Math.Min(stream.Length,most)];
                int got=0, read;
                while(got<bytes.Length && (read=stream.Read(bytes,got,bytes.Length-got))>0) got+=read;
                if(got<bytes.Length) Array.Resize(ref bytes,got);
                return bytes;
            }
        }
        static byte[] Head(string file,ref bool unread) {
            try { return Read(file,HeaderSize); } catch(FileNotFoundException) { return null; } catch(Exception e) when(Disk(e)) { unread=true; return null; }
        }
        /// File.Exists also says "no" when it could not look; this throws then.
        static bool IsFile(string path) { var seen=Seen(path); return seen!=null && (seen.Value & FileAttributes.Directory)==0; }
        static SaveSlot Unreadable(string container) {
            return new SaveSlot { Container=container, Problem="could not be read just now", Unread=true, Auto=container.StartsWith("SARC0015",StringComparison.OrdinalIgnoreCase) };
        }

        /// The folder the runtime keeps a container in (container_dir): the name with every byte
        /// but letters, digits, - and _ written as %XX, cut at 100, then ~ and a 64-bit FNV-1a of
        /// the exact name.
        internal static string ContainerFolder(string name) {
            ulong hash=0xcbf29ce484222325UL;
            var readable=new StringBuilder();
            foreach(byte b in Encoding.UTF8.GetBytes(name)) {
                hash=unchecked((hash^b)*0x100000001b3UL);
                char c=(char)b;
                if(Char.IsAsciiLetterOrDigit(c) || c=='-' || c=='_') readable.Append(c); else readable.Append('%').Append(b.ToString("X2"));
            }
            if(readable.Length>100) readable.Length=100;
            return readable+"~"+hash.ToString("x16");
        }
        /// A version's names: container, display name, then one for each blob. Null if it is cut.
        static List<string> Manifest(byte[] bytes) {
            var strict=new UTF8Encoding(false,true);
            var names=new List<string>();
            for(int at=0;at<bytes.Length;) {
                if(bytes.Length-at<4) return null;
                uint length=BitConverter.ToUInt32(bytes,at); at+=4;
                if(length>(uint)(bytes.Length-at)) return null;
                try { names.Add(strict.GetString(bytes,at,(int)length)); } catch(ArgumentException) { return null; }
                at+=(int)length;
            }
            return names.Count>=2 ? names : null;
        }
        /// The runtime's own test of a version (xgamesave.rs, `current`): the manifest reads to its
        /// end, the count written before it agrees (versions from before the count have none), the
        /// folder is the one its name hashes to, and every blob is there. A version that fails is
        /// passed over for the next lower one, so progress is never shown from one of those.
        static bool Complete(string container,string version) {
            string manifest=Path.Combine(version,"manifest"), count=Path.Combine(version,"blobs");
            if(!IsFile(manifest)) return false;
            var names=Manifest(Read(manifest,1<<20));
            if(names==null) return false;
            int blobs=names.Count-2;
            if(IsFile(count) && !Read(count,16).AsSpan().SequenceEqual(BitConverter.GetBytes((uint)blobs))) return false;
            if(!String.Equals(ContainerFolder(names[0]),container,StringComparison.OrdinalIgnoreCase)) return false;
            for(int i=0;i<blobs;i++) if(!IsFile(Path.Combine(version,i.ToString()))) return false;
            return true;
        }
        /// v1, v2 ...: no leading zero, digits only, as the runtime reads them.
        static long Version(string name) {
            long n;
            return name.Length>1 && name[0]=='v' && name[1]!='0' && name.Skip(1).All(Char.IsAsciiDigit) && Int64.TryParse(name.Substring(1),out n) ? n : -1;
        }

        /// The name behind a file or folder name of the layout before versions (xgamesave.rs,
        /// `decode`); null for one the runtime passes over, a SARC0001.bak say.
        static string Decoded(string file) {
            if(file.Contains('.')) return null;
            var bytes=new List<byte>(); var from=Encoding.UTF8.GetBytes(file);
            for(int i=0;i<from.Length;i++) {
                if(from[i]!='%') { bytes.Add(from[i]); continue; }
                if(i+2>=from.Length || !Char.IsAsciiHexDigit((char)from[i+1]) || !Char.IsAsciiHexDigit((char)from[i+2])) return null;
                bytes.Add(Convert.ToByte(""+(char)from[i+1]+(char)from[i+2],16)); i+=2;
            }
            try { return new UTF8Encoding(false,true).GetString(bytes.ToArray()); } catch(ArgumentException) { return null; }
        }

        /// The save a container folder holds now: the highest version the runtime would open, or
        /// (the layout before versions) a file of the folder itself. Null if it holds none.
        internal static SaveSlot ReadContainer(string folder) {
            string full=Path.GetFileName(folder), container=full;
            int tilde=full.IndexOf('~');
            if(tilde>0) container=full.Substring(0,tilde);
            bool unread=false;
            try {
                if(tilde>=0) {
                    var versions=Directory.GetDirectories(folder).Select(d=>new { d, n=Version(Path.GetFileName(d)) }).Where(x=>x.n>0).OrderByDescending(x=>x.n).ToList();
                    foreach(var version in versions) {
                        if(!Complete(full,version.d)) continue;
                        string blob=Path.Combine(version.d,"0");
                        var slot=ReadHeader(Head(blob,ref unread),container) ?? (unread ? Unreadable(container) : new SaveSlot { Container=container, Problem="not a story save this launcher can read" });
                        slot.Loads=true;
                        if(File.Exists(blob)) slot.Bytes=new FileInfo(blob).Length;
                        return slot;
                    }
                    return versions.Count==0 ? null : new SaveSlot { Container=container, Problem="incomplete: the game could not open it" };
                }
                string name=Decoded(full);
                if(name==null) return null;
                // Moved to versions already, and the old folder not yet removed: the runtime opens
                // the new one and deletes this.
                string moved=Path.Combine(Path.GetDirectoryName(folder),ContainerFolder(name));
                if(Directory.Exists(moved) && ReadContainer(moved)?.Loads==true) return null;
                foreach(string file in Directory.GetFiles(folder).Where(f=>Decoded(Path.GetFileName(f))!=null).OrderByDescending(f=>new FileInfo(f).Length).Take(8)) {
                    var slot=ReadHeader(Head(file,ref unread),container);
                    if(slot==null) continue;
                    slot.Bytes=new FileInfo(file).Length; slot.Loads=true; slot.OldLayout=true;
                    return slot;
                }
                return unread ? Unreadable(container) : null;
            } catch(IOException) { } catch(UnauthorizedAccessException) { }
            return Unreadable(container);
        }

        /// The only user the runtime has (xuser.rs): it looks nowhere else under `saves`.
        internal const string User="0009000000000001";
        /// The story saves under one profile folder (the folder that holds `saves`), newest first.
        internal static List<SaveSlot> ReadSlots(string folder) { return SlotsIn(Path.Combine(folder,"saves")); }
        static List<SaveSlot> SlotsIn(string saves) {
            var slots=new List<SaveSlot>();
            // A folder that cannot be read (a link that leads nowhere, say) is shown as that, and hides
            // no other.
            Action<string> unread=dir=>slots.Add(new SaveSlot { Container=Path.GetFileName(dir), Problem="could not be read just now" });
            try { if(!There(saves)) return slots; } catch(Exception e) when(Disk(e)) { unread(saves); return slots; }
            // saves\<user>\<service configuration>\<container>; some builds leave a level out.
            // Those are shown, but the runtime would not find them.
            var level=new List<string> { saves };
            for(int depth=0;depth<3;depth++) {
                var next=new List<string>();
                foreach(string dir in level) {
                    bool right=depth==2 && String.Equals(Path.GetFileName(Path.GetDirectoryName(dir)),User,StringComparison.OrdinalIgnoreCase);
                    string[] children;
                    try { children=Directory.GetDirectories(dir); } catch(Exception e) when(Disk(e)) { unread(dir); continue; }
                    foreach(string child in children) {
                        string name=Path.GetFileName(child);
                        // .gone: a save the runtime deleted and removes at its next look.
                        if(name.EndsWith(".gone",StringComparison.OrdinalIgnoreCase)) continue;
                        if(name.StartsWith("SARC",StringComparison.OrdinalIgnoreCase)) {
                            var slot=ReadContainer(child);
                            if(slot==null) continue;
                            if(!right) slot.Loads=false;
                            slots.Add(slot);
                        } else next.Add(child);
                    }
                }
                level=next;
            }
            slots=slots.OrderByDescending(s=>s.SavedUtc ?? DateTime.MinValue).ThenBy(s=>s.Container).ToList();
            // The game's Continue opens the story save with the newest time.
            var newest=slots.FirstOrDefault(s=>s.SavedUtc!=null);
            if(newest!=null) newest.Newest=true;
            return slots;
        }

        // ---- finding -------------------------------------------------------------------------

        sealed class Known { public string Root, Relative, Build; }
        /// Default data folders, each from its build's own source or documentation.
        static readonly Known[] Defaults={
            new Known { Root="LOCAL", Relative=@"larp\data", Build="Larp (LarpCity), or a fork that keeps its folder" },
            new Known { Root="LOCAL", Relative=@"darner\data", Build="Darner" },
            new Known { Root="LOCALLOW", Relative=@"darner\data", Build="Darner" },
            new Known { Root="LOCAL", Relative=@"victory\data", Build="VIctory, FoxHound or OceanDrive" },
            new Known { Root="LOCAL", Relative=@"victory\data-profile2", Build="VIctory, FoxHound or OceanDrive (profile 2)" },
            new Known { Root="LOCAL", Relative=@"victory\data-profile3", Build="VIctory, FoxHound or OceanDrive (profile 3)" },
            new Known { Root="LOCAL", Relative=@"victory\data-profile4", Build="VIctory, FoxHound or OceanDrive (profile 4)" },
            new Known { Root="LOCAL", Relative=@"dilih-stable\data", Build="DropItLikeItsHot" },
            new Known { Root="LOCAL", Relative=@"mothercore\data", Build="Mothercore" },
            new Known { Root="LOCAL", Relative=@"clancy\data", Build="Clancy" },
            new Known { Root="LOCAL", Relative=@"jaxe\data", Build="JAXE" },
            new Known { Root="LOCAL", Relative=@"leonida\data", Build="Project Echidna" },
            new Known { Root="LOCAL", Relative=@"kaixabank\data", Build="Kaixabank" },
            new Known { Root="LOCAL", Relative=@"miranda\data", Build="Miranda" },
            new Known { Root="LOCAL", Relative=@"Leila\data", Build="Leila" },
            new Known { Root="ROAMING", Relative=@"app.skuza.vodka\data", Build="Vodka" },
            new Known { Root="ROAMING", Relative=@"app.tequila.launcher\data", Build="Tequila" },
            new Known { Root="ROAMING", Relative=@"Zetra\Launcher\data", Build="Hyperport" },
            new Known { Root="ROAMING", Relative=@"funk-larp\data", Build="funk-larp" },
            new Known { Root="ROAMING", Relative=@"GimzzyLarp\data", Build="GIMZZY" },
            new Known { Root="ROAMING", Relative=@"app.mandy.launcher\data", Build="Mandy" },
        };
        /// Programs that name the build whose folder they are in (the runtime or its launcher).
        static readonly string[][] Programs={
            new[]{"Liveleek.exe","Liveleek (another copy)"},
            new[]{"vodka.exe","Vodka"}, new[]{"vodka-launcher.exe","Vodka"},
            new[]{"tequila.exe","Tequila"}, new[]{"tequila-launcher.exe","Tequila"},
            new[]{"Hyperport.exe","Hyperport"}, new[]{"HyperportLauncher.exe","Hyperport"},
            new[]{"dilih-stable.exe","DropItLikeItsHot"}, new[]{"funk-launcher.exe","funk-larp"},
            new[]{"GimzzyLarp.exe","GIMZZY"}, new[]{"darner.exe","Darner"},
            new[]{"Foxhound.exe","FoxHound"}, new[]{"victory.exe","VIctory or FoxHound"}, new[]{"OceanDrive.exe","OceanDrive"},
            new[]{"mothercore.exe","Mothercore"}, new[]{"Mothercore Launcher.exe","Mothercore"},
            new[]{"clancy.exe","Clancy"}, new[]{"Clancy Launcher.exe","Clancy"},
            new[]{"jaxe.exe","JAXE"}, new[]{"jaxe Launcher.exe","JAXE"},
            new[]{"leonida.exe","Mandy"}, new[]{"mandy-launcher.exe","Mandy"},
            new[]{"kaixabank.exe","Kaixabank"}, new[]{"Kaixabank Launcher.exe","Kaixabank"},
            // Several builds share this launcher's name; the folder's own name is shown with it.
            new[]{"larp-launcher.exe","A Larp fork (larp-launcher.exe)"},
            new[]{"larp.exe","A Larp build (larp.exe)"},
        };

        static string Folder(string root) {
            switch(root) {
                case "LOCAL": return Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
                case "ROAMING": return Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData);
                default:
                    string local=Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
                    return local.Length==0 ? "" : Path.Combine(Path.GetDirectoryName(local) ?? "","LocalLow");
            }
        }

        /// The build a `data` folder beside an install belongs to, by the programs next to it.
        internal static string BuildBeside(string data) {
            string home=Path.GetDirectoryName(data);
            if(String.IsNullOrEmpty(home)) return "Unknown build";
            foreach(var program in Programs) {
                try {
                    if(File.Exists(Path.Combine(home,program[0])) || File.Exists(Path.Combine(home,"bin",program[0]))) {
                        // The folder's name tells two installs of one build apart; left out
                        // when it only repeats the build's name.
                        string folder=Path.GetFileName(home.TrimEnd('\\','/'));
                        return folder.IndexOf(program[1].Split(' ')[0],StringComparison.OrdinalIgnoreCase)>=0 && !program[1].Contains("(") ? program[1] : program[1]+" in "+folder;
                    }
                } catch(IOException) { } catch(UnauthorizedAccessException) { }
            }
            return "Unknown build in "+Path.GetFileName(home.TrimEnd('\\','/'));
        }

        [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)]
        static extern SafeFileHandle CreateFileW(string name,uint access,uint share,IntPtr security,uint creation,uint flags,IntPtr template);
        [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)]
        static extern uint GetFinalPathNameByHandleW(SafeFileHandle file,[Out] char[] path,uint length,uint flags);
        /// The form Windows takes at any length, for a whole path that is too long for the plain one. .NET
        /// does the same inside its own calls. A manifest that asks for long paths would work only on a
        /// PC where they are switched on in the registry as well.
        internal static string AnyLength(string full) {
            return full.Length<248 || full.StartsWith(@"\\?\",StringComparison.Ordinal) || full.StartsWith(@"\\.\",StringComparison.Ordinal) ? full
                : full.StartsWith(@"\\",StringComparison.Ordinal) ? @"\\?\UNC\"+full.Substring(2) : @"\\?\"+full;
        }
        /// A folder's real place, whichever part of its path is a link; null if it cannot be opened.
        static string Resolve(string folder) {
            // No access asked for, shared with everyone, a folder allowed (FILE_FLAG_BACKUP_SEMANTICS).
            using(var handle=CreateFileW(AnyLength(folder),0,7,IntPtr.Zero,3,0x02000000,IntPtr.Zero)) {
                if(handle.IsInvalid) return null;
                var text=new char[1024];
                uint length=GetFinalPathNameByHandleW(handle,text,(uint)text.Length,0);
                if(length>text.Length) { text=new char[length]; length=GetFinalPathNameByHandleW(handle,text,length,0); }
                if(length==0 || length>text.Length) return null;
                string path=new string(text,0,(int)length);
                return path.StartsWith(@"\\?\UNC\",StringComparison.Ordinal) ? @"\\"+path.Substring(8) : path.StartsWith(@"\\?\",StringComparison.Ordinal) ? path.Substring(4) : path;
            }
        }
        /// The same for a path that may not be there yet: its nearest folder that is, and the rest.
        internal static string Final(string path) {
            try {
                string full=Path.GetFullPath(path).TrimEnd('\\','/'), rest="";
                for(string at=full;!String.IsNullOrEmpty(at);at=Path.GetDirectoryName(at)) {
                    string real=Resolve(at.EndsWith(":") ? at+"\\" : at);
                    if(real!=null) return real.TrimEnd('\\','/')+rest;
                    rest="\\"+Path.GetFileName(at)+rest;
                }
                return full;
            } catch(IOException) { return path; } catch(UnauthorizedAccessException) { return path; } catch(ArgumentException) { return path; } catch(NotSupportedException) { return path; }
        }
        internal static bool Same(string a,string b) { return String.Equals(a,b,StringComparison.OrdinalIgnoreCase); }
        internal static bool Within(string item,string root) { return Same(item,root) || item.StartsWith(root+"\\",StringComparison.OrdinalIgnoreCase); }
        static bool Disk(Exception e) { return e is IOException || e is UnauthorizedAccessException; }
        /// What is at a path, or null when there is nothing. Directory.Exists also says "no" when it
        /// could not look; this throws then.
        static FileAttributes? Seen(string path) {
            try { return File.GetAttributes(path); } catch(FileNotFoundException) { return null; } catch(DirectoryNotFoundException) { return null; }
        }
        internal static bool There(string folder) { var seen=Seen(folder); return seen!=null && (seen.Value & FileAttributes.Directory)!=0; }
        /// Every file below a folder. SearchOption.AllDirectories passes over a link that leads nowhere
        /// as if it were empty; this throws there, as for anything else that cannot be read.
        static IEnumerable<string> Files(string folder) {
            foreach(string file in Directory.EnumerateFiles(folder)) yield return file;
            foreach(string inner in Directory.EnumerateDirectories(folder)) foreach(string file in Files(inner)) yield return file;
        }
        /// At least one file, at any depth. The runtime makes an empty `storage` at every start, so
        /// the folder alone proves nothing. Throws when a part of it cannot be read before a file is
        /// found: whoever asks may be about to delete it, or to say that there is nothing.
        static bool HasFiles(string folder) { return There(folder) && Files(folder).Any(); }
        /// The same for showing: true, and `unread`, for what cannot be read.
        static bool Holds(string folder,out bool unread) {
            unread=false;
            try { return HasFiles(folder); } catch(Exception e) when(Disk(e)) { return unread=true; }
        }
        static string IdFor(string folder) {
            using(var sha=System.Security.Cryptography.SHA1.Create())
                return BitConverter.ToString(sha.ComputeHash(Encoding.UTF8.GetBytes(folder.ToUpperInvariant())),0,6).Replace("-","").ToLowerInvariant();
        }
        static bool Hex8(string name) { return name.Length==8 && name.All(Uri.IsHexDigit); }

        internal const string OwnFound="In Liveleek's own data folder";
        /// The save sets in one data folder (the folder a build's LARP_DATA_DIR names). `backups`
        /// adds what copies into Liveleek moved aside there.
        internal static List<SaveSet> SetsIn(string data,string build,string found,string titleInUse,bool backups=false) {
            var sets=new List<SaveSet>();
            try {
                if(!Directory.Exists(data)) return sets;
                foreach(string title in Directory.GetDirectories(data)) {
                    string name=Path.GetFileName(title);
                    if(!Hex8(name)) continue;
                    var folders=new List<KeyValuePair<string,string>> { new KeyValuePair<string,string>(title,null) };
                    // Darner's extra profiles, and a title folder nested in itself (a merge gone
                    // wrong; upstream's migration notes): each is a profile of its own.
                    string profiles=Path.Combine(title,"profiles");
                    if(Directory.Exists(profiles)) foreach(string p in Directory.GetDirectories(profiles)) folders.Add(new KeyValuePair<string,string>(p,"profile "+Path.GetFileName(p)));
                    string nested=Path.Combine(title,name);
                    if(Directory.Exists(nested)) folders.Add(new KeyValuePair<string,string>(nested,"a second copy nested inside the first"));
                    foreach(var folder in folders) {
                        var slots=ReadSlots(folder.Key);
                        if(slots.Count==0) continue;
                        bool direct=folder.Value==null;
                        var set=new SaveSet {
                            Build=build+(direct ? "" : " ("+folder.Value+")"), Found=found, Data=data, Folder=folder.Key, Slots=slots, Direct=direct,
                            Saves=Path.Combine(folder.Key,"saves"), Storage=Path.Combine(folder.Key,"storage"), Real=Final(folder.Key)
                        };
                        set.Id=IdFor(set.Real); set.HasStorage=Holds(set.Storage,out set.StorageUnread); set.InPlace=MayStay(set,titleInUse);
                        set.Note=!set.Loads ? "None of these is where Liveleek's runtime looks, or whole enough for it to open, so they are only shown."
                            : (set.StorageUnread ? "The storage folder beside these saves could not be read just now. " : set.HasStorage ? "" : "There is no storage folder beside these saves, or it is empty. ")+
                              (slots.Any(s=>s.OldLayout) ? "Some are in an older layout, which Liveleek would rewrite if it used the folder in place, so they can only be copied." : "");
                        set.Note=set.Note.Trim();
                        sets.Add(set);
                    }
                    if(backups && Same(name,titleInUse)) sets.AddRange(Backups(title).Where(b=>b.Slots.Count>0 || b.HasStorage || Holds(b.Saves,out _)));
                }
            } catch(IOException) { } catch(UnauthorizedAccessException) { }
            return sets;
        }
        /// In place means pointing Liveleek's data folder at `data`: the runtime then looks in
        /// <data>\<title id>, nowhere deeper, and rewrites saves in the layout before versions.
        static bool MayStay(SaveSet set,string titleInUse) {
            return set.Direct && set.Loads && !set.Slots.Any(s=>s.OldLayout) && Same(Path.GetFileName(set.Folder),titleInUse);
        }
        /// Which set is which right now: `inUse` and `home` are title folders. The data folder can
        /// change after the search (Game files, or a set used in place).
        internal static void Mark(IEnumerable<SaveSet> sets,string inUse,string home,string titleInUse) {
            string now=Final(inUse), own=Same(inUse,home) ? now : Final(home);
            foreach(var set in sets) {
                set.Own=set.Backup==null && Same(set.Real,now);
                set.Home=set.Backup==null && Same(set.Real,own);
                set.InPlace=set.Backup==null && MayStay(set,titleInUse);
            }
        }
        /// The set as it is on the disk now, or null if it is gone.
        internal static SaveSet Again(SaveSet set,string titleInUse) {
            var now=(set.Backup!=null ? Backups(Path.GetDirectoryName(set.Folder)) : SetsIn(set.Data,"","",titleInUse)).FirstOrDefault(s=>s.Id==set.Id);
            if(now!=null && set.Backup==null) { now.Build=set.Build; now.Found=set.Found; }
            return now;
        }
        /// The data folders a folder picked by hand can mean: itself, its `data`, the one it is a
        /// title folder of, or the one above when `saves` or something inside it was picked.
        internal static List<string> DataFolders(string picked) {
            var data=new List<string> { picked, Path.Combine(picked,"data") };
            string parent=Path.GetDirectoryName(picked);
            if(!String.IsNullOrEmpty(parent)) data.Add(parent);
            string at=picked;
            for(int up=0;up<6 && !String.IsNullOrEmpty(at);up++,at=Path.GetDirectoryName(at)) {
                string name=Path.GetFileName(at);
                if(!Same(name,"saves") && !Same(name,"storage") && !BackupName.IsMatch(name)) continue;
                for(int above=0;above<4 && !String.IsNullOrEmpty(at=Path.GetDirectoryName(at));above++) data.Add(at);
                break;
            }
            return data.Distinct(StringComparer.OrdinalIgnoreCase).ToList();
        }

        internal sealed class Result {
            public List<SaveSet> Sets=new List<SaveSet>();
            public int Places;
            public bool TimedOut;
        }

        /// The data folder a Vodka or Tequila launcher was told to use (paths.dataDir).
        static string Configured(string config) {
            try {
                if(!File.Exists(config)) return null;
                using(var doc=JsonDocument.Parse(File.ReadAllText(config))) {
                    JsonElement paths, dir;
                    if(doc.RootElement.ValueKind==JsonValueKind.Object && doc.RootElement.TryGetProperty("paths",out paths) && paths.ValueKind==JsonValueKind.Object
                        && paths.TryGetProperty("dataDir",out dir) && dir.ValueKind==JsonValueKind.String) return dir.GetString();
                }
            // InvalidOperationException: a string with half a character pair (\ud800) in it.
            } catch(IOException) { } catch(UnauthorizedAccessException) { } catch(JsonException) { } catch(InvalidOperationException) { }
            return null;
        }

        /// Everything found. `own` is Liveleek's own data folder, listed first; `inUse` the other
        /// build's folder it uses in place, if it does. `deep` also walks the fixed drives for
        /// `data` folders beside installs, for at most `budget`. `roots` replaces the drives, and
        /// `appData` the three AppData folders (Local, Roaming, LocalLow), with a scratch tree's
        /// for the self-test and the preview pictures.
        internal static Result Find(string own,string gameFolder,string titleInUse,bool deep,TimeSpan budget,CancellationToken cancel,
            Action<Result> progress=null,string[] roots=null,string[] appData=null,string inUse=null) {
            var result=new Result();
            var seen=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            string ownTitle=Path.Combine(own,titleInUse), usedTitle=inUse==null ? ownTitle : Path.Combine(inUse,titleInUse);
            // Returns whether there are saves there, listed before or not.
            Func<string,string,string,bool,bool> add=(data,build,found,isOwn)=> {
                if(String.IsNullOrWhiteSpace(data)) return false;
                result.Places++;
                var sets=SetsIn(data,build,found,titleInUse,isOwn);
                Mark(sets,usedTitle,ownTitle,titleInUse);
                foreach(var set in sets) if(seen.Add(set.Real)) result.Sets.Add(set);
                return sets.Count>0;
            };
            add(own,"Liveleek",OwnFound,true);
            // Local, Roaming and LocalLow, in that order.
            if(appData==null) appData=new[]{ Folder("LOCAL"), Folder("ROAMING"), Folder("LOCALLOW") };
            Func<string,string> home=which=> {
                int index=which=="LOCAL" ? 0 : which=="ROAMING" ? 1 : 2;
                return index<appData.Length ? appData[index] ?? "" : "";
            };
            foreach(var known in Defaults) {
                string root=home(known.Root);
                if(root.Length>0) add(Path.Combine(root,known.Relative),known.Build,"Its default data folder",false);
            }
            foreach(var launcher in new[]{ new[]{"app.skuza.vodka","Vodka"}, new[]{"app.tequila.launcher","Tequila"} }) {
                string roaming=home("ROAMING");
                string chosen=roaming.Length==0 ? null : Configured(Path.Combine(roaming,launcher[0],"launcher-config.json"));
                if(chosen!=null && Path.IsPathFullyQualified(chosen)) add(chosen,launcher[1],"The data folder chosen in its launcher",false);
            }
            // Vodka and Tequila use `data` in the game's folder when there is one.
            if(!String.IsNullOrWhiteSpace(gameFolder)) add(Path.Combine(gameFolder,"data"),"A build that keeps its data in the game's folder (Vodka, Tequila)","Beside the game",false);
            // Any other build that follows the common rule: <AppData>\<name>\data.
            foreach(string root in appData) {
                try {
                    if(root.Length==0 || !Directory.Exists(root)) continue;
                    foreach(string dir in Directory.GetDirectories(root)) {
                        if(cancel.IsCancellationRequested) return result;
                        add(Path.Combine(dir,"data"),"Unknown build ("+Path.GetFileName(dir)+")","A data folder in "+Path.GetFileName(root.TrimEnd('\\','/')),false);
                    }
                } catch(IOException) { } catch(UnauthorizedAccessException) { }
            }
            // The folder used in place, if none of the places above is it (its name is better there).
            if(inUse!=null) add(inUse,BuildBeside(inUse),"The folder Liveleek uses in place",false);
            if(progress!=null) progress(result);
            if(!deep) return result;

            // Beside installs: breadth first, so builds near a drive's root are found first.
            var watch=Stopwatch.StartNew();
            var queue=new Queue<KeyValuePair<string,int>>();
            if(roots==null) {
                var start=new List<string>();
                foreach(var drive in DriveInfo.GetDrives()) {
                    try { if(drive.DriveType==DriveType.Fixed && drive.IsReady) start.Add(drive.RootDirectory.FullName); }
                    catch(IOException) { } catch(UnauthorizedAccessException) { }
                }
                foreach(var special in new[]{ Environment.SpecialFolder.DesktopDirectory, Environment.SpecialFolder.MyDocuments, Environment.SpecialFolder.UserProfile }) {
                    string path=Environment.GetFolderPath(special);
                    if(path.Length>0) start.Add(path);
                }
                string downloads=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),"Downloads");
                if(Directory.Exists(downloads)) start.Add(downloads);
                roots=start.ToArray();
            }
            foreach(string root in roots) queue.Enqueue(new KeyValuePair<string,int>(root,0));
            var walked=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            const int MaxDepth=4;
            int sinceProgress=0;
            while(queue.Count>0) {
                if(cancel.IsCancellationRequested) return result;
                if(watch.Elapsed>budget) { result.TimedOut=true; break; }
                var at=queue.Dequeue();
                if(!walked.Add(at.Key.TrimEnd('\\','/'))) continue;
                string[] children;
                try { children=Directory.GetDirectories(at.Key); }
                catch(IOException) { continue; } catch(UnauthorizedAccessException) { continue; }
                foreach(string child in children) {
                    string name=Path.GetFileName(child);
                    if(name.Equals("data",StringComparison.OrdinalIgnoreCase)) {
                        int before=result.Sets.Count;
                        bool saves=add(child,BuildBeside(child),"Beside an install",false);
                        if(result.Sets.Count>before && progress!=null) progress(result);
                        // Without saves it may be any folder of that name, D:\Data\Games among them.
                        if(saves) continue;
                    }
                    if(at.Value+1>MaxDepth || Skipped(name)) continue;
                    try {
                        var attributes=File.GetAttributes(child);
                        // Links are not followed; hidden system folders hold no installs.
                        if((attributes & FileAttributes.ReparsePoint)!=0 || (attributes & (FileAttributes.Hidden|FileAttributes.System))==(FileAttributes.Hidden|FileAttributes.System)) continue;
                    } catch(IOException) { continue; } catch(UnauthorizedAccessException) { continue; }
                    queue.Enqueue(new KeyValuePair<string,int>(child,at.Value+1));
                }
                if(++sinceProgress>=400 && progress!=null) { sinceProgress=0; progress(result); }
            }
            return result;
        }
        static readonly HashSet<string> SkippedNames=new HashSet<string>(StringComparer.OrdinalIgnoreCase) {
            "Windows","ProgramData","$Recycle.Bin","System Volume Information","Recovery","PerfLogs","AppData","node_modules",".git",
            "WindowsApps","WinSxS","Microsoft","Common Files","Package Cache","$WinREAgent","Config.Msi","MSOCache","OneDriveTemp"
        };
        static bool Skipped(string name) { return SkippedNames.Contains(name) || name.StartsWith(".") || name.StartsWith("$"); }

        // ---- bringing a set in ---------------------------------------------------------------

        /// The programs that can have saves open: every runtime named above and this one's own. An
        /// open launcher window writes none, so launchers are not among them.
        static readonly string[] Runtimes=Install.RuntimeProcesses.Concat(Programs.Select(p=>Path.GetFileNameWithoutExtension(p[0])))
            .Where(n=>n.IndexOf("launcher",StringComparison.OrdinalIgnoreCase)<0 && !Same(n,"Liveleek")).Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
        /// The names of the programs running now. The tests put a made-up list here.
        internal static Func<HashSet<string>> ProcessNames=()=> {
            var names=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            foreach(var process in Process.GetProcesses())
                using(process) try { names.Add(process.ProcessName); } catch(InvalidOperationException) { }
            return names;
        };
        /// Whoever started it: a running game saves on top of whatever is put under it, and one
        /// that saves while its folder is copied leaves the copy half old and half new.
        internal static void RefuseRunning() {
            var now=ProcessNames();
            string busy=Runtimes.FirstOrDefault(now.Contains);
            if(busy!=null) throw new InvalidOperationException("Close the game first: "+busy+".exe is running, and it may be writing its saves.");
        }

        static void RefuseLinks(string folder) {
            foreach(string entry in Directory.EnumerateFileSystemEntries(folder,"*",SearchOption.AllDirectories))
                if((File.GetAttributes(entry) & FileAttributes.ReparsePoint)!=0)
                    throw new InvalidOperationException("That folder contains a link ("+Path.GetFileName(entry)+"), so it was not copied. Copy it by hand if you trust it.");
        }
        /// Every file below a folder with its size and the time it was last written.
        static SortedDictionary<string,(long Size,long Written)> Listing(string folder) {
            var files=new SortedDictionary<string,(long,long)>(StringComparer.OrdinalIgnoreCase);
            foreach(string file in Files(folder)) {
                var info=new FileInfo(file);
                files[Path.GetRelativePath(folder,file)]=(info.Length,info.LastWriteTimeUtc.Ticks);
            }
            return files;
        }
        /// A listing in one line, for telling whether anything in a folder has changed since.
        static string Digest(string folder) {
            string text=String.Join("\n",Listing(folder).Select(f=>f.Key+"|"+f.Value.Size+"|"+f.Value.Written));
            using(var sha=System.Security.Cryptography.SHA256.Create()) return Convert.ToHexString(sha.ComputeHash(Encoding.UTF8.GetBytes(text)));
        }
        static bool SameFiles(string a,string b) { return Listing(a).SequenceEqual(Listing(b)); }
        /// Reads something a copy depends on; when that fails, says which folder it was.
        static T MustRead<T>(string folder,Func<T> read) {
            try { return read(); }
            catch(Exception e) when(Disk(e)) {
                throw new IOException("Not everything in "+folder+" could be read, so nothing was changed ("+e.Message.TrimEnd('.')+"). If a link in it leads nowhere, connect its drive or remove the link, then try again.",e);
            }
        }
        /// Both halves of a set as they are now. They belong together, so they are compared together.
        static string State(SaveSet set) {
            return MustRead(set.Folder,()=>(There(set.Saves) ? Digest(set.Saves) : "none")+" "+(!There(set.Storage) ? "none" : HasFiles(set.Storage) ? Digest(set.Storage) : "empty"));
        }
        const string Changed="Those saves changed while they were being copied, so nothing was changed here. Close the program that uses them and try again.";
        /// A set in a folder where a copy was cut short can be two halves of different saves.
        static void RefuseCutSource(SaveSet set,string destination) {
            string title=set.Backup==null ? set.Folder : Path.GetDirectoryName(set.Folder);
            // Liveleek's own folder is put right before anything is copied (TakeBackAll).
            if(Same(Final(title),destination) || Unfinished(title)==null) return;
            throw new InvalidOperationException("A copy into that folder was cut short, so its saves and its storage folder may not belong together, and nothing was copied. Put it back first: in the Liveleek it belongs to"+(set.Backup==null ? ", or here after choosing Use this folder in place." : "."));
        }
        static void CopyTree(string from,string to) {
            Directory.CreateDirectory(to);
            foreach(string dir in Directory.GetDirectories(from)) CopyTree(dir,Path.Combine(to,Path.GetFileName(dir)));
            foreach(string file in Directory.GetFiles(from)) {
                string target=Path.Combine(to,Path.GetFileName(file));
                // Not File.Copy: that takes a file another program is writing, and carries a
                // read-only mark over, which later stops the copy from being moved or removed.
                using(var input=new FileStream(file,FileMode.Open,FileAccess.Read,FileShare.Read,1<<16,FileOptions.SequentialScan))
                using(var output=new FileStream(target,FileMode.CreateNew,FileAccess.Write,FileShare.None,1<<16)) input.CopyTo(output,1<<20);
                File.SetLastWriteTimeUtc(target,File.GetLastWriteTimeUtc(file));
            }
        }
        /// Copies one folder into the work folder and makes sure of it. Returns the file count.
        static int Bring(string from,string to) {
            var before=MustRead(from,()=>Listing(from));
            CopyTree(from,to);
            Step("copied "+Path.GetFileName(to));
            if(!Listing(from).SequenceEqual(before)) throw new IOException(Changed);
            if(!Listing(to).Select(f=>(f.Key,f.Value.Size)).SequenceEqual(before.Select(f=>(f.Key,f.Value.Size)))) throw new IOException("The copy did not match the original, so nothing was changed.");
            return before.Count;
        }

        /// Called between the steps of a copy and of putting one back; the tests break them there.
        internal static Action<string> CopyStep;
        static void Step(string name) { if(CopyStep!=null) CopyStep(name); }
        /// A rename. A virus scanner or an indexer can hold a new folder for a moment.
        static void Move(string from,string to) {
            for(int again=4;;again--) {
                try { Directory.Move(from,to); return; }
                catch(IOException) when(again>0 && Directory.Exists(from) && !Directory.Exists(to)) { }
                catch(UnauthorizedAccessException) when(again>0 && Directory.Exists(from) && !Directory.Exists(to)) { }
                Thread.Sleep(70);
            }
        }
        static bool Undone(Action action) {
            try { action(); return true; } catch(IOException) { return false; } catch(UnauthorizedAccessException) { return false; }
        }
        /// Removes a folder without files in it. Never a file: one written this moment stops it.
        static void RemoveEmpty(string folder) {
            if((File.GetAttributes(folder) & FileAttributes.ReparsePoint)==0) foreach(string inner in Directory.GetDirectories(folder)) RemoveEmpty(inner);
            Directory.Delete(folder);
        }
        /// Removes a work folder (never saves or a backup). What cannot be removed stays for the next
        /// copy, and without its marker it says nothing about the saves. A marker that is held stays with
        /// all it speaks of: with only a part of that left it would tell of a copy cut short.
        static void Discard(string work) {
            if(!Undone(()=>File.Delete(Path.Combine(work,Marker)))) return;
            Undone(()=> {
                if(!Directory.Exists(work)) return;
                foreach(string file in Directory.EnumerateFiles(work,"*",SearchOption.AllDirectories))
                    if((File.GetAttributes(file) & FileAttributes.ReadOnly)!=0) File.SetAttributes(file,FileAttributes.Normal);
                Directory.Delete(work,true);
            });
        }
        /// The folders copies made here (import-<stamp>-<letters>.tmp), and nobody else's.
        static readonly System.Text.RegularExpressions.Regex WorkName=new System.Text.RegularExpressions.Regex(@"^import-\d{8}-\d{6}(-\d+)?-[^-]+\.tmp$",System.Text.RegularExpressions.RegexOptions.IgnoreCase);
        static string[] WorkFolders(string folder) {
            try { return There(folder) ? Directory.GetDirectories(folder,"import-*.tmp").Where(w=>WorkName.IsMatch(Path.GetFileName(w))).ToArray() : new string[0]; }
            catch(Exception e) when(Disk(e)) { throw Unsure(folder,e); }
        }
        /// Not knowing whether a copy was cut short is not the same as knowing that none was.
        static IOException Unsure(string folder,Exception why) {
            return new IOException("It could not be read whether the last copy of saves into "+folder+" was finished ("+why.Message.TrimEnd('.')+"). Close any program that has that folder open, then try again.",why);
        }

        // ---- a copy that was cut short ---------------------------------------------------------

        /// Lies in the work folder from just before the first rename until all of them are done.
        const string Marker="moving";
        /// What a marker says: the stamp of the backup, which of the two parts were to be moved
        /// aside, which were to be put in their place, whether a copy of the storage folder was put
        /// beside the backup, and what the new parts looked like. That last tells what was played
        /// since from what was only copied; a time would not, once the clock was set back.
        sealed class Exchange {
            internal string Folder, Work, Stamp;
            internal bool SavesAside, StorageAside, NewSaves, NewStorage, StorageCopied;
            /// Digests of the new parts; empty when the marker does not say.
            internal string SavesWere="", StorageWere="";
            internal string Live(bool saves) { return Path.Combine(Folder,saves ? "saves" : "storage"); }
            internal string Aside(bool saves) { return Live(saves)+"-backup-"+Stamp; }
            internal string Staged(bool saves) { return Path.Combine(Work,saves ? "saves" : "storage"); }
            /// Moved aside, and still there.
            internal bool Gone(bool saves) { return (saves ? SavesAside : StorageAside) && There(Aside(saves)); }
            /// The new part is in place: there was none, or it is in the backup.
            internal bool Placed(bool saves) {
                return (saves ? NewSaves : NewStorage) && There(Live(saves)) && !There(Staged(saves)) && (Gone(saves) || !(saves ? SavesAside : StorageAside)) && !Went(saves);
            }
            /// It was in place, and went to a backup with what was played on it. What is in place now came
            /// after that.
            bool Went(bool saves) { string later=Later; return later!=null && There(Live(saves)+"-backup-"+later); }
            /// Not every new part is in place. False for a copy that ended between its last rename and
            /// the removal of the marker: that one is whole, and may have been played since.
            internal bool Open { get { return There(Staged(true)) || There(Staged(false)); } }
            internal bool Moved { get { return Gone(true) || Gone(false) || Placed(true) || Placed(false); } }
            /// Open, and something was moved.
            internal bool Half { get { return Open && Moved; } }
            internal string[] Kept { get { return new[]{ true, false }.Where(Gone).Select(s=>Path.GetFileName(Aside(s))).ToArray(); } }
            /// The backup that what was in place since then goes to. Written down before the first of
            /// its two folders is moved, so that a second try puts the other one beside it.
            string LaterFile { get { return Path.Combine(Work,"later"); } }
            internal string Later {
                get {
                    if(Seen(LaterFile)==null) return null;
                    string stamp=Encoding.ASCII.GetString(SaveSearch.Read(LaterFile,64));
                    return BackupName.IsMatch("saves-backup-"+stamp) ? stamp : null;
                }
                set { using(var file=new FileStream(LaterFile,FileMode.Create,FileAccess.Write,FileShare.None,4096,FileOptions.WriteThrough)) { file.Write(Encoding.ASCII.GetBytes(value)); file.Flush(true); } }
            }
            internal void Write() {
                if(NewSaves) SavesWere=Digest(Staged(true));
                if(NewStorage) StorageWere=Digest(Staged(false));
                string text=String.Join("\n",Stamp,(SavesAside ? "saves " : "")+(StorageAside ? "storage" : ""),(NewSaves ? "saves " : "")+(NewStorage ? "storage" : ""),StorageCopied ? "copy" : "",SavesWere,StorageWere);
                using(var file=new FileStream(Path.Combine(Work,Marker),FileMode.Create,FileAccess.Write,FileShare.None,4096,FileOptions.WriteThrough)) { file.Write(Encoding.ASCII.GetBytes(text)); file.Flush(true); }
            }
            internal static Exchange Read(string folder,string work) {
                string marker=Path.Combine(work,Marker);
                if(Seen(marker)==null) return null;
                var m=new Exchange { Folder=folder, Work=work };
                string[] lines=Encoding.ASCII.GetString(SaveSearch.Read(marker,4096)).Split('\n');
                if(lines.Length>=4 && lines[0].Length>=15) {
                    m.Stamp=lines[0]; m.SavesAside=lines[1].Contains("saves"); m.StorageAside=lines[1].Contains("storage");
                    m.NewSaves=lines[2].Contains("saves"); m.NewStorage=lines[2].Contains("storage"); m.StorageCopied=lines[3]=="copy";
                    if(lines.Length>=6) { m.SavesWere=lines[4]; m.StorageWere=lines[5]; }
                } else {
                    // Its text was lost with the power: the work folder's name has the stamp, and what
                    // is missing now and lies in that backup was moved there.
                    string name=Path.GetFileName(work); int end=name.LastIndexOf('-');
                    if(!name.StartsWith("import-",StringComparison.OrdinalIgnoreCase) || end<=7) return null;
                    m.Stamp=name.Substring(7,end-7);
                    m.NewSaves=true; m.NewStorage=There(m.Staged(false));
                    // Liveleek's own saves are in place: not moved yet, or home again from a put back that did
                    // not get to its end. No backup of them is there then, and the new ones are in the work
                    // folder or went to a backup with what was played on them. (`later` can have lost its text
                    // too: what is in place is left alone then.)
                    bool home=There(m.Live(true)) && !There(m.Aside(true)) && (There(m.Staged(true)) || m.Went(true) || Seen(m.LaterFile)!=null && m.Later==null);
                    m.SavesAside=home || HasFiles(m.Aside(true));
                    // A new storage folder that is not in place yet: the earlier one is in the backup or
                    // still where it was, unless the backup's is empty, which says that there was none.
                    // With the saves home again, an empty one in the backup is only a left-over; and new saves
                    // come into place only after the earlier storage has left.
                    // Without a new one, what lies in the backup is a copy; with nothing there, that copy went
                    // back already.
                    bool kept=HasFiles(m.Aside(false));
                    m.StorageAside=m.NewStorage && (kept || !home && !m.Placed(true) && (!There(m.Aside(false)) || !There(m.Live(false))));
                    m.StorageCopied=!m.NewStorage && (kept || !There(m.Aside(false)));
                }
                return m;
            }
        }
        /// The copies into this title folder that did not get to their end, newest first.
        static List<Exchange> Cut(string titleFolder) {
            var work=WorkFolders(titleFolder);
            try { return work.OrderByDescending(w=>w,StringComparer.OrdinalIgnoreCase).Select(w=>Exchange.Read(titleFolder,w)).Where(m=>m!=null).ToList(); }
            catch(Exception e) when(Disk(e)) { throw Unsure(titleFolder,e); }
        }
        /// Takes a copy back by renames alone, so it needs no room on the disk. First what is in the way
        /// goes: new parts to the work folder again, or, once a game has written to any of them (one
        /// started without this launcher), both parts together to a backup of their own. Then what was
        /// moved aside comes back, the saves first; the storage folder only once they are there,
        /// because the two belong together. Can be run again after it failed part way: until the last
        /// folder is back, something is still aside (Moved). Returns where what was played since is.
        static string TakeBack(Exchange m,DateTime now) {
            // Nothing was moved: what is in place is Liveleek's own, and may have been played since.
            bool half=m.Moved;
            // The storage folder that stayed in use was written to since; the backup has it as it was.
            bool written=half && m.StorageCopied && m.Gone(true) && There(m.Aside(false)) && !(There(m.Live(false)) && SameFiles(m.Aside(false),m.Live(false)));
            // What is in place of a part is not what Liveleek had: that is aside, or there was none.
            Func<bool,bool> other=saves=>half && (saves ? !m.SavesAside || m.Gone(true) : m.StorageAside ? m.Gone(false) : !m.StorageCopied || written);
            // What cannot be read counts as played: it is kept, and a rename does not need to read it.
            Func<bool,bool> changed=saves=> {
                string live=m.Live(saves);
                if(!other(saves) || !There(live)) return false;
                try { return m.Placed(saves) ? Digest(live)!=(saves ? m.SavesWere : m.StorageWere) : HasFiles(live); } catch(Exception e) when(Disk(e)) { return true; }
            };
            string later=m.Later;
            bool played=later!=null || changed(true) || changed(false);
            foreach(bool saves in new[]{ false, true }) {
                string live=m.Live(saves);
                if(!other(saves)) continue;
                if(played) {
                    if(later==null || There(live) && There(live+"-backup-"+later)) { m.Later=later=FreeStamp(m.Folder,now); Step("putting back"); }
                    // An empty folder in a backup says that there was none.
                    if(There(live)) Move(live,live+"-backup-"+later); else Directory.CreateDirectory(live+"-backup-"+later);
                } else if(There(live)) {
                    if(m.Placed(saves)) Move(live,m.Staged(saves)); else if(m.Gone(saves) || written) RemoveEmpty(live);
                }
                Step("putting back");
            }
            if(written) { Move(m.Aside(false),m.Live(false)); Step("putting back"); }
            foreach(bool saves in new[]{ true, false }) if(m.Gone(saves)) { Move(m.Aside(saves),m.Live(saves)); Step("putting back"); }
            // The other half of that backup: an empty folder, or a copy of the storage that never left.
            foreach(bool saves in new[]{ true, false }) {
                string rest=m.Aside(saves);
                Undone(()=> {
                    if(!There(rest)) return;
                    if(!HasFiles(rest)) RemoveEmpty(rest);
                    else if(!saves && m.StorageCopied && There(m.Live(false)) && SameFiles(rest,m.Live(false))) Move(rest,Path.Combine(m.Work,"own-storage"));
                });
                Step("putting back");
            }
            return later==null ? "" : " What was in place since then is kept in "+String.Join(" and ",new[]{ "saves", "storage" }.Select(n=>n+"-backup-"+later).Where(n=>Directory.Exists(Path.Combine(m.Folder,n))))+".";
        }
        static string FreeStamp(string titleFolder,DateTime now) {
            string stamp=now.ToString("yyyyMMdd-HHmmss",System.Globalization.CultureInfo.InvariantCulture), first=stamp;
            for(int n=2;Directory.Exists(Path.Combine(titleFolder,"saves-backup-"+stamp)) || Directory.Exists(Path.Combine(titleFolder,"storage-backup-"+stamp));n++) stamp=first+"-"+n;
            return stamp;
        }

        // ---- the backups a copy makes ----------------------------------------------------------

        static readonly System.Text.RegularExpressions.Regex BackupName=new System.Text.RegularExpressions.Regex(@"^(saves|storage)-backup-(\d{8}-\d{6})(-\d+)?$",System.Text.RegularExpressions.RegexOptions.IgnoreCase);
        /// What copies moved aside in a title folder, newest first. A pair of folders with one
        /// stamp belongs together; an empty one says that there was none when the copy was made.
        internal static List<SaveSet> Backups(string titleFolder) {
            var sets=new List<SaveSet>();
            try {
                if(!Directory.Exists(titleFolder)) return sets;
                foreach(var pair in Directory.GetDirectories(titleFolder,"*-backup-*").Select(d=>new { d, name=BackupName.Match(Path.GetFileName(d)) }).Where(x=>x.name.Success)
                    .GroupBy(x=>x.name.Groups[2].Value+x.name.Groups[3].Value)) {
                    DateTime made;
                    if(!DateTime.TryParseExact(pair.First().name.Groups[2].Value,"yyyyMMdd-HHmmss",System.Globalization.CultureInfo.InvariantCulture,System.Globalization.DateTimeStyles.None,out made)) continue;
                    var number=pair.First().name.Groups[3].Value;
                    int nth;
                    var set=new SaveSet {
                        Build="Liveleek, backup from "+made.ToString("d MMM yyyy, HH:mm",System.Globalization.CultureInfo.InvariantCulture), Found="Moved aside by Liveleek before a copy",
                        Data=Path.GetDirectoryName(titleFolder), Backup=made, BackupNumber=number.Length>1 && Int32.TryParse(number.Substring(1),out nth) ? nth : 1,
                        Saves=Path.Combine(titleFolder,"saves-backup-"+pair.Key), Storage=Path.Combine(titleFolder,"storage-backup-"+pair.Key)
                    };
                    bool saves=Directory.Exists(set.Saves), storage=Directory.Exists(set.Storage);
                    set.Folder=saves ? set.Saves : set.Storage;
                    set.Real=Final(set.Folder); set.Id=IdFor(set.Real);
                    set.Slots=SlotsIn(set.Saves); set.HasStorage=Holds(set.Storage,out set.StorageUnread);
                    string without=set.Slots.Count>0 ? "" : !saves ? "No saves are kept with it, only a storage folder. " : Holds(set.Saves,out _) ? "There are no story saves in it. " : "There were no saves then, only a storage folder. ";
                    set.Note=without+(!storage ? "No storage folder was kept with it, so putting it back leaves the one there is now, which may belong to other saves."
                        : set.StorageUnread ? "Its storage folder could not be read just now, and it does not go back without it."
                        : set.HasStorage ? "Its storage folder is kept with it and goes back too." : "There was no storage folder then.");
                    sets.Add(set);
                }
            } catch(IOException) { } catch(UnauthorizedAccessException) { }
            return sets.OrderByDescending(s=>s.Backup).ThenByDescending(s=>s.BackupNumber).ToList();
        }
        /// The folders that hold what Liveleek had before a copy that was cut short between its
        /// moves (a crash, a power cut, or a folder that could not be moved back). None when there
        /// had been nothing before it; null when no copy was cut short. An IOException when that
        /// could not be read.
        internal static string[] Unfinished(string titleFolder) {
            var cut=Cut(titleFolder);
            try { return cut.FirstOrDefault(m=>m.Half)?.Kept; } catch(Exception e) when(Disk(e)) { throw Unsure(titleFolder,e); }
        }
        /// Takes back a copy that was cut short, so that everything is where it was before it.
        internal static string Mend(string titleFolder,DateTime now) {
            RefuseRunning();
            if(!Directory.Exists(titleFolder)) throw new DirectoryNotFoundException("The folder is not there: "+titleFolder);
            using(Hold(titleFolder)) {
                var kept=Unfinished(titleFolder);
                string since=TakeBackAll(titleFolder,now);
                if(since==null) return "No copy is cut short any more. Nothing was changed.";
                return (kept!=null && kept.Length>0 ? "What was there before the copy is back in its place." : "What the copy had put there was taken out again.")+since;
            }
        }
        /// Under the lock, before anything else is done there. Returns null when nothing was half done,
        /// else what to say about what was played since.
        static string TakeBackAll(string titleFolder,DateTime now) {
            string since=null;
            foreach(var cut in Cut(titleFolder).Where(m=>m.Open)) {
                try { bool half=cut.Half; string kept=TakeBack(cut,now); if(half) since+=kept; }
                catch(Exception e) when(e is IOException || e is UnauthorizedAccessException) { throw new IOException(Stuck("An earlier copy was cut short",cut,e),e); }
            }
            foreach(string left in WorkFolders(titleFolder)) Discard(left);
            return since;
        }
        /// Why the game must not start on this title folder now, or null. A start would make new,
        /// empty folders where the missing ones belong, or use saves with a storage folder that is
        /// not theirs. Someone who took `saves` away on purpose may play.
        internal static string CutShort(string titleFolder) {
            string[] kept;
            try {
                if(WorkFolders(titleFolder).Length==0) return null;
                try { using(Hold(titleFolder)) { } } catch(UnauthorizedAccessException) { }
                kept=Unfinished(titleFolder);
            } catch(IOException e) { return e.Message; }
            return kept==null ? null : kept.Length>0 ? "The last copy of saves was cut short, and what was there before it is in "+String.Join(" and ",kept)+". Open Game files, Saves from another build, and put it back first."
                : "The last copy of saves was cut short before all of it was in place. Open Game files, Saves from another build, and take it out or copy again first.";
        }

        /// One copy at a time into a title folder, whichever window or launcher makes it. Windows
        /// removes the file with the process that holds it.
        static FileStream Hold(string titleFolder) {
            try { return new FileStream(Path.Combine(titleFolder,"liveleek-import.lock"),FileMode.OpenOrCreate,FileAccess.ReadWrite,FileShare.None,1,FileOptions.DeleteOnClose); }
            catch(IOException e) when((e.HResult & 0xFFFF)==32) { throw new IOException("Another Liveleek window is copying saves into this folder now. Wait until it is done.",e); }
        }

        /// Copies a set's `saves` (and `storage`) into `destination`, the title folder of
        /// Liveleek's own data. Never merges: what is there is moved aside first, whole, into
        /// saves-backup-<time> and storage-backup-<time> beside it (a merge can leave two
        /// versions of one slot, and the runtime opens the highest complete one and may remove
        /// the rest; upstream's migration notes). The source is only read. Returns what to tell
        /// the user.
        ///
        /// Everything is copied into a work folder and compared first, so that only renames are
        /// left. A rename that fails puts back what was moved, by renames: nothing that was in
        /// place is ever deleted here. Once both new folders are in place the copy has succeeded,
        /// whatever happens to the work folder. A backup goes back the same way, and what it
        /// replaces is moved aside like anything else.
        ///
        /// A backup is always a pair. When the source has no storage folder Liveleek's stays where
        /// it is, and a copy of it goes beside the saves that were moved aside, or beside an empty
        /// folder when there were none: whatever is played or copied after that, it can come back.
        /// The source is a pair too: both halves are compared again once both are copied.
        ///
        /// What cannot be read is an error here, and never counts as empty or as not there.
        ///
        /// A copy that an earlier run left half done is taken back first (TakeBack). For the backup
        /// it had made, that is all there is to do.
        internal static string Copy(SaveSet source,string destination,DateTime now) {
            bool back=source.Backup!=null;
            string from=Final(source.Folder), to=Final(destination);
            if(Same(from,to)) throw new InvalidOperationException("Those are the saves Liveleek already uses.");
            // A set nested inside Liveleek's own folder may be brought in; one that holds Liveleek's
            // folder, or lies in what is about to be moved aside, may not.
            if(Within(to,from) || Within(from,Path.Combine(to,"saves")) || Within(from,Path.Combine(to,"storage")))
                throw new InvalidOperationException("That folder and Liveleek's own are inside one another, so nothing was copied.");
            if(WorkFolders(destination).Any(w=>Within(from,Final(w)))) throw new InvalidOperationException("Those saves are in a folder that an unfinished copy left ("+from+"), so nothing was copied. Move them somewhere else first.");
            if(!source.Loads) throw new InvalidOperationException("Liveleek's runtime would not find or open those saves, so they were not copied.");
            if(!back && !Directory.Exists(source.Saves)) throw new DirectoryNotFoundException("Those saves are no longer there. Search again.");
            RefuseRunning();
            // Liveleek's own backups may hold a link: it was there when they were the saves in use.
            if(!back) { RefuseLinks(source.Saves); if(Directory.Exists(source.Storage)) RefuseLinks(source.Storage); }
            RefuseCutSource(source,to);
            Directory.CreateDirectory(destination);
            using(Hold(destination)) {
                string saves=Path.Combine(destination,"saves"), storage=Path.Combine(destination,"storage");
                string taken=TakeBackAll(destination,now);
                if(back && !There(source.Folder)) {
                    if(taken!=null) return "What Liveleek had before the copy that was cut short is back in its place."+taken;
                    throw new DirectoryNotFoundException("Those saves are no longer there. Search again.");
                }

                string state=State(source);
                bool withStorage=back ? There(source.Storage) : MustRead(source.Storage,()=>HasFiles(source.Storage));
                bool hadSaves=There(saves), hadStorage=withStorage && There(storage), pair=!withStorage && MustRead(storage,()=>HasFiles(storage));
                string stamp=FreeStamp(destination,now), work=Path.Combine(destination,"import-"+stamp+"-"+Guid.NewGuid().ToString("N").Substring(0,8)+".tmp");
                var move=new Exchange { Folder=destination, Work=work, Stamp=stamp, SavesAside=hadSaves, StorageAside=hadStorage, NewSaves=true, NewStorage=withStorage, StorageCopied=pair };
                int files=0;
                try {
                    // A backup of a storage folder alone: no saves is what goes back with it.
                    if(back && !There(source.Saves)) Directory.CreateDirectory(move.Staged(true)); else files+=Bring(source.Saves,move.Staged(true));
                    Step("saves done");
                    if(withStorage) files+=Bring(source.Storage,move.Staged(false));
                    if(pair) Bring(storage,Path.Combine(work,"own-storage"));
                    RefuseRunning();
                    RefuseCutSource(source,to);
                    if(State(source)!=state) throw new IOException(Changed);
                } catch { Discard(work); throw; }

                try {
                    move.Write();
                    // The other half of the backup: a copy, or an empty folder for a part that was not there.
                    if(pair) Move(Path.Combine(work,"own-storage"),move.Aside(false));
                    else if(hadSaves && !hadStorage) Directory.CreateDirectory(move.Aside(false));
                    if((hadStorage || pair) && !hadSaves) Directory.CreateDirectory(move.Aside(true));
                    Step("paired");
                    if(hadSaves) Move(saves,move.Aside(true));
                    Step("moved saves");
                    if(hadStorage) Move(storage,move.Aside(false));
                    Step("moved storage");
                    Move(move.Staged(true),saves);
                    Step("placed saves");
                    if(withStorage) Move(move.Staged(false),storage);
                } catch(Exception error) {
                    try { TakeBack(move,now); }
                    catch(Exception e) when(e is IOException || e is UnauthorizedAccessException) { throw new IOException(Stuck("The copy stopped ("+error.Message.TrimEnd('.')+")",move,e),error); }
                    Discard(work);
                    throw;
                }
                Discard(work);
                string kept=!hadSaves && !hadStorage && !pair ? "" : " What was there before is kept in "+String.Join(" and ",new[]{ hadSaves ? Path.GetFileName(move.Aside(true)) : null, hadStorage || pair ? Path.GetFileName(move.Aside(false)) : null }.Where(n=>n!=null))+", beside the new files.";
                string noStorage=withStorage ? "" : pair ? " There was no storage folder to copy, so Liveleek's own was left as it is."
                    : " Neither that build nor Liveleek has a storage folder, so the game may start from the beginning.";
                return (back ? "Put back " : "Copied ")+files+(files==1 ? " file." : " files.")+kept+noStorage+taken;
            }
        }
        static string Stuck(string what,Exchange m,Exception why) {
            return what+", and "+(m.Kept.Length==0 ? "the part of it already in place could not be taken out again ("+why.Message.TrimEnd('.')+"). Close any program that has "+m.Folder+" open, then copy the saves once more."
                : "what Liveleek had before could not be put back. It is whole, in "+String.Join(" and ",m.Kept)+" in "+m.Folder+". Close any program that has that folder open, then put it back from this window.");
        }
    }
}
