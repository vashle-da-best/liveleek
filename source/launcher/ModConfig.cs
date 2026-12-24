using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;

namespace Liveleek {
    /// A settings file of one mod in a profile's folder, as the Mods page lists it (1.3.58).
    internal sealed class ModConfigFile {
        /// Its place in the profile's folder ('/' separated).
        internal string Place;
        /// The mod's release has it, so there is a default to go back to. False for a file the mod
        /// wrote itself the first time it ran.
        internal bool Shipped;
        /// No longer what the launcher placed: the player or the mod wrote to it.
        internal bool Changed;
        internal long Size;
    }

    /// A settings file read for the editor: its text, and how the file stored it, so that saving
    /// keeps the file's encoding, its byte-order mark and its line endings.
    internal sealed class ModConfigText {
        /// The text with '\n' between lines, as the page's editor holds it.
        internal string Text;
        /// The text with the file's own line ends, which can be mixed.
        internal string Raw;
        internal string Newline;
        Encoding encoding; byte[] mark;

        /// UTF-8 unless the file says otherwise with a byte-order mark. A file that is not valid
        /// UTF-8 is read byte for byte (Latin-1), which writes every byte back as it was.
        internal static ModConfigText Decode(byte[] data) {
            var read=new ModConfigText { mark=new byte[0] };
            if(data.Length>=3 && data[0]==0xEF && data[1]==0xBB && data[2]==0xBF) { read.encoding=new UTF8Encoding(false,true); read.mark=new byte[]{0xEF,0xBB,0xBF}; }
            else if(data.Length>=2 && data[0]==0xFF && data[1]==0xFE) { read.encoding=new UnicodeEncoding(false,false,true); read.mark=new byte[]{0xFF,0xFE}; }
            else if(data.Length>=2 && data[0]==0xFE && data[1]==0xFF) { read.encoding=new UnicodeEncoding(true,false,true); read.mark=new byte[]{0xFE,0xFF}; }
            else read.encoding=new UTF8Encoding(false,true);
            string text;
            try { text=read.encoding.GetString(data,read.mark.Length,data.Length-read.mark.Length); }
            catch(DecoderFallbackException) {
                if(read.mark.Length>0) throw new InvalidDataException("That file is not text.");
                read.encoding=Encoding.Latin1; text=read.encoding.GetString(data);
            }
            if(text.IndexOf('\0')>=0) throw new InvalidDataException("That file is not text.");
            // A file with no line break yet gets the kind Windows programs write.
            read.Newline=text.Contains("\r\n") || !text.Contains('\n') ? "\r\n" : "\n";
            read.Raw=text; read.Text=Lines(text);
            return read;
        }
        internal static string Lines(string text) { return (text ?? "").Replace("\r\n","\n").Replace('\r','\n'); }
        /// `text` as this file stores text, with one kind of line end.
        internal byte[] Encode(string text) {
            string lines=Lines(text);
            return EncodeRaw(Newline=="\r\n" ? lines.Replace("\n","\r\n") : lines);
        }
        /// The same for text that has its line ends already.
        internal byte[] EncodeRaw(string lines) {
            if(lines.IndexOf('\0')>=0) throw new ArgumentException("A settings file cannot hold that character.");
            if(ReferenceEquals(encoding,Encoding.Latin1) && lines.Any(c=>c>255))
                throw new InvalidOperationException("This file is not stored as UTF-8, and a character you typed cannot be stored the way it is. Remove it, or edit the file in the profile's folder.");
            byte[] body;
            try { body=encoding.GetBytes(lines); }
            catch(EncoderFallbackException) { throw new ArgumentException("A settings file cannot hold that character."); }
            return mark.Concat(body).ToArray();
        }
    }

    /// The settings files of a profile's mods: found, read, saved and put back (1.3.58).
    /// Everything stays in the profile's live\ folder; the library's copy is the default and is
    /// never written. Sync (ModLive.cs) already keeps a settings file that was changed, over an
    /// update and while its mod is off, so a file saved here is kept the same way.
    internal sealed partial class ModStore {
        /// The largest file the page's editor takes.
        internal const int ConfigLimit=512*1024;
        static readonly HashSet<string> SettingsKinds=new HashSet<string>(StringComparer.OrdinalIgnoreCase) {
            ".ini",".cfg",".conf",".config",".json",".jsonc",".json5",".toml",".yaml",".yml",".properties" };
        /// Data and manifests under those names, seen in the 178 mods of the catalog that can be
        /// installed (22 Dec 2026): what a release says about itself, a .NET program's own files,
        /// and the launcher's and the runtime's. Plain .txt and .xml are not listed at all: in
        /// those mods they are item, place and people lists, and not one was a settings file.
        static readonly Regex NotSettings=new Regex(@"(?i)^(readme|licen[cs]e|changelog|credits)([ ._-].*)?$|^(mod|package|package-lock|load-report)\.json$|^(resource|fxmanifest|cargo)\.toml$|(^|\.)manifest\.[a-z0-9]+$|\.(deps|runtimeconfig)\.json$|\.example\.[a-z0-9]+$");
        internal static bool IsSettings(string place) {
            string name=place.Substring(place.LastIndexOf('/')+1);
            return SettingsKinds.Contains(Path.GetExtension(name)) && !NotSettings.IsMatch(name);
        }
        static bool Plain(FileInfo info) { return info.Exists && (info.Attributes & (FileAttributes.ReparsePoint|FileAttributes.Directory))==0; }

        // Every version that a Save or Restore default replaced, each under its own name:
        // config-backups\<place>.<date>-<time>, with -before-default after it for the second. One
        // name for all of them (the first builds of 1.3.58) lost the version the page had just
        // promised to keep at the next Save, and at the next start when a player name was set.
        internal const int BackupsKept=10;
        const string BeforeDefault="-before-default";
        static readonly Regex BackupStamp=new Regex(@"^\.\d{8}-\d{6}(-\d+)?(-before-default)?$");
        /// The kept versions of a settings file, newest first.
        internal List<string> ConfigBackups(string id,string place) {
            string plain=Path.Combine(ProfileFolder(id),"config-backups",place.Replace('/','\\')), folder=Path.GetDirectoryName(plain), name=Path.GetFileName(plain);
            if(!Directory.Exists(folder)) return new List<string>();
            return Directory.GetFiles(folder,name+".*").Where(f=>BackupStamp.IsMatch(Path.GetFileName(f).Substring(name.Length)))
                .OrderByDescending(f=>File.GetLastWriteTimeUtc(f)).ThenByDescending(f=>f,StringComparer.OrdinalIgnoreCase).ToList();
        }
        /// Writes `before` as a new version and returns where. Nothing that is there is replaced.
        string KeepVersion(string id,string place,byte[] before,bool forDefault) {
            string plain=Path.Combine(ProfileFolder(id),"config-backups",place.Replace('/','\\'))+"."+DateTime.Now.ToString("yyyyMMdd-HHmmss",System.Globalization.CultureInfo.InvariantCulture);
            string end=forDefault ? BeforeDefault : "", file=plain+end;
            Directory.CreateDirectory(Path.GetDirectoryName(file));
            for(int n=2;File.Exists(file);n++) file=plain+"-"+n+end;
            try { using(var stream=new FileStream(file,FileMode.CreateNew,FileAccess.Write,FileShare.None)) stream.Write(before,0,before.Length); }
            catch { Forget(file); throw; }
            return file;
        }
        static void Forget(string file) { try { File.Delete(file); } catch(IOException) { } catch(UnauthorizedAccessException) { } }
        /// The newest ten of each kind stay. The versions Restore default replaced are counted
        /// apart, so that no number of saves removes the one the page said it kept.
        void PruneVersions(string id,string place) {
            foreach(var kind in ConfigBackups(id,place).GroupBy(f=>f.EndsWith(BeforeDefault,StringComparison.OrdinalIgnoreCase)))
                foreach(string old in kind.Skip(BackupsKept)) Forget(old);
        }
        /// Replaces a settings file by `after`, the version before kept first. If the file cannot
        /// be written, it is as it was and so are the versions kept earlier.
        void Write(string id,string place,string file,byte[] before,byte[] after,bool forDefault) {
            RefuseReadOnly(file);
            string kept=KeepVersion(id,place,before,forDefault);
            try { Replace(file,after); } catch { Forget(kept); throw; }
            PruneVersions(id,place);
        }
        static void RefuseReadOnly(string file) {
            if((File.GetAttributes(file) & FileAttributes.ReadOnly)!=0)
                throw new InvalidOperationException(Path.GetFileName(file)+" is marked read-only, so it was not changed. Remove that mark in the file's properties first.");
        }

        /// Folders of a profile that every mod shares. A file in one of them is a mod's own only
        /// when it carries the name of one of that mod's loadable files (Cars.asi, Cars.ini).
        static readonly HashSet<string> Shared=new HashSet<string>(StringComparer.OrdinalIgnoreCase) { "mods","plugins","scripts","packages","profiles" };
        /// Folders of files that are not settings: translations, a repository's own, and looks.
        static readonly Regex NotSettingsFolder=new Regex(@"(?i)(^|/)(locales?|lang|langs|languages?|translations?|i18n|l10n|licen[cs]es?|docs?|\.[^/]+|themes?|skins?)/");
        /// The folder of a profile that is `place`'s mod's own: mods/Menu of mods/Menu/a/b.ini,
        /// Tool of Tool/x.ini; null for a file that lies in a shared folder.
        static string OwnFolder(string place) {
            string[] parts=place.Split('/');
            if(parts.Length<2) return null;
            if(!Shared.Contains(parts[0])) return parts[0];
            return parts.Length<3 ? null : parts[0]+"/"+parts[1];
        }

        /// The settings files of `mod` in the profile's folder: those its release shipped, and
        /// those it wrote itself where mods write them: at the top of a folder of its own, or
        /// beside one of its loadable files under that file's name. Most menus and every
        /// multiplayer mod looked at keep their real settings in a file of the second kind, made
        /// at their first start, which placed.json does not know. Files too large for the editor
        /// and translations are left out. A mod that is off has none here: its changed settings
        /// wait in stash\. What such a mod wrote itself is found with `places`, where its files
        /// would be placed (CarrySettings).
        internal List<ModConfigFile> Configs(ModProfile p,string mod,IEnumerable<string> places=null) {
            lock(gate) {
                var found=new Dictionary<string,ModConfigFile>(StringComparer.OrdinalIgnoreCase);
                string live=Live(p.Id); var placed=Placed(p.Id);
                var mine=places==null ? placed.Where(x=>x.Value.Mod==mod).ToList() : places.Select(x=>new KeyValuePair<string,PlacedFile>(x,new PlacedFile { Mod=mod })).ToList();
                Func<string,bool> wanted=place=>ModPaths.Safe(place) && IsSettings(place) && !NotSettingsFolder.IsMatch(place);
                foreach(var pair in mine) {
                    if(!pair.Value.Copy || !wanted(pair.Key)) continue;
                    var info=new FileInfo(At(live,pair.Key));
                    if(Plain(info) && info.Length<=ConfigLimit) found[pair.Key]=new ModConfigFile { Place=pair.Key, Shipped=true, Changed=Changed(info.FullName,pair.Value), Size=info.Length };
                }
                // Made by the mod itself: `named` keeps only files called after one of its own.
                Action<string,string> look=(prefix,named)=> {
                    string folder=prefix.Length==0 ? live : At(live,prefix.TrimEnd('/'));
                    if(!Directory.Exists(folder)) return;
                    foreach(var info in new DirectoryInfo(folder).EnumerateFiles().Take(400)) {
                        string place=prefix+info.Name;
                        if(named!=null && !Path.GetFileNameWithoutExtension(info.Name).Equals(named,StringComparison.OrdinalIgnoreCase)) continue;
                        if(found.ContainsKey(place) || placed.ContainsKey(place) || !wanted(place) || !Plain(info) || info.Length>ConfigLimit) continue;
                        found[place]=new ModConfigFile { Place=place, Shipped=false, Changed=true, Size=info.Length };
                    }
                };
                var folders=new SortedSet<string>(StringComparer.OrdinalIgnoreCase);
                foreach(var pair in mine) {
                    string own=OwnFolder(pair.Key);
                    if(own!=null) folders.Add(own+"/");
                    if(!ModLayout.Loadable(pair.Key)) continue;
                    int cut=pair.Key.LastIndexOf('/');
                    string prefix=pair.Key.Substring(0,cut+1), stem=Path.GetFileNameWithoutExtension(pair.Key.Substring(cut+1));
                    look(prefix,stem);
                    // The folder a mod makes for itself at its first start: mods\Cars\ of mods\Cars.asi.
                    if(ModPaths.Safe(prefix+stem+"/x")) folders.Add(prefix+stem+"/");
                }
                foreach(string folder in folders.Take(40)) look(folder,null);
                // ReShade writes its settings beside itself under its own name, not its DLL's.
                if(mod==ModLayout.ReShade && mine.Count>0) { look("","ReShade"); look("","ReShadePreset"); }
                // The mod's own (or changed) files first: they are the ones a player is after.
                return found.Values.OrderBy(x=>x.Shipped && !x.Changed).ThenBy(x=>x.Place.Count(c=>c=='/')).ThenBy(x=>x.Place,StringComparer.OrdinalIgnoreCase).Take(60).ToList();
            }
        }
        /// The file of `place`, only if it is one of that mod's settings files now.
        string ConfigFile(ModProfile p,string mod,string place) {
            if(place==null || !ModPaths.Safe(place) || !IsSettings(place)) throw new ArgumentException("Unknown settings file.");
            if(!Configs(p,mod).Any(x=>x.Place.Equals(place,StringComparison.OrdinalIgnoreCase))) throw new InvalidOperationException("That settings file is no longer there.");
            return At(Live(p.Id),place);
        }
        internal ModConfigText ReadConfig(ModProfile p,string mod,string place) {
            lock(gate) {
                string file=ConfigFile(p,mod,place);
                long size=new FileInfo(file).Length;
                if(size>ConfigLimit) throw new InvalidOperationException("That file is too large to edit here ("+Size(size)+"). Edit it in the profile's folder.");
                return ModConfigText.Decode(File.ReadAllBytes(file));
            }
        }
        static void Replace(string file,byte[] data) {
            string tmp=file+"."+Guid.NewGuid().ToString("N")+".tmp";
            try { File.WriteAllBytes(tmp,data); File.Move(tmp,file,true); }
            finally { if(File.Exists(tmp)) File.Delete(tmp); }
        }
        /// Saves `text` as the file's text. The file as it was before goes to the profile's
        /// config-backups\. False when nothing differs, and nothing is written.
        internal bool SaveConfig(ModProfile p,string mod,string place,string text) {
            lock(gate) {
                string file=ConfigFile(p,mod,place);
                byte[] before=File.ReadAllBytes(file); var read=ModConfigText.Decode(before);
                // Compared as text: a file with two kinds of line end is not rewritten for nothing.
                if(ModConfigText.Lines(text)==read.Text) return false;
                byte[] after=read.Encode(text);
                if(after.Length>ConfigLimit) throw new InvalidOperationException("That is too large to save here. Edit the file in the profile's folder.");
                Write(p.Id,place,file,before,after,false);
                return true;
            }
        }
        /// Puts the mod's own file back, as its release shipped it. What was there goes to
        /// config-backups\, and the file counts as unchanged again.
        internal void DefaultConfig(ModProfile p,string mod,string place) {
            lock(gate) {
                string file=ConfigFile(p,mod,place);
                if(!Make(p).Files.TryGetValue(place,out var want) || want.Mod.Id!=mod) throw new InvalidOperationException("The mod did not ship that file, so there is no default to go back to.");
                string from=want.Mod.PathOf(want.File);
                if(!File.Exists(from)) throw new InvalidOperationException("The mod's own files are not on this PC. Use Repair on the Mods page first.");
                Write(p.Id,place,file,File.ReadAllBytes(file),File.ReadAllBytes(from),true);
                Unchanged(p.Id,place,file,new PlacedFile { Mod=mod, Version=want.Mod.Version, Copy=true });
            }
        }
        /// Counts `file` as the one the launcher placed, as it is now.
        void Unchanged(string id,string place,string file,PlacedFile as_) {
            var placed=Placed(id); var info=new FileInfo(file);
            as_.Size=info.Length; as_.Time=info.LastWriteTimeUtc.Ticks; placed[place]=as_;
            Install.Write(PlacedList(id),new JsonCodec().Serialize(placed));
        }
    }

    /// One `key = value` line of a settings file, read and changed where it stands (1.3.58).
    /// Text here has '\n' between lines (ModConfigText). `section` null: a file without
    /// [headings], where the key may stand anywhere.
    internal static class ModIni {
        static bool Heading(string line,out string name) {
            string t=line.Trim(); name=null;
            if(t.Length<2 || t[0]!='[' || t[t.Length-1]!=']') return false;
            name=t.Substring(1,t.Length-2).Trim(); return true;
        }
        static bool Entry(string line,string key,out int valueAt) {
            valueAt=-1; string t=line.TrimStart();
            if(t.Length==0 || t[0]=='#' || t[0]==';') return false;
            int equals=line.IndexOf('=');
            if(equals<0 || !line.Substring(0,equals).Trim().Equals(key,StringComparison.OrdinalIgnoreCase)) return false;
            valueAt=equals+1; return true;
        }
        static bool In(string now,string section) { return section==null || (now!=null && now.Equals(section,StringComparison.OrdinalIgnoreCase)); }
        /// Where the key's value stands in `text`, whatever its line ends: without the quotes some
        /// files put round it, and without a comment after it (a ; or # with a space before it).
        static bool Value(string text,string section,string key,out int at,out int length) {
            string now=null; at=length=0;
            for(int start=0;start<=text.Length;) {
                int end=text.IndexOfAny(new[]{'\r','\n'},start); if(end<0) end=text.Length;
                string line=text.Substring(start,end-start);
                if(Heading(line,out string name)) now=name;
                else if(In(now,section) && Entry(line,key,out int from)) {
                    int first=from, last=line.Length;
                    while(first<last && Char.IsWhiteSpace(line[first])) first++;
                    int quote=first<last && line[first]=='"' ? line.IndexOf('"',first+1) : -1;
                    if(quote>0) { first++; last=quote; }
                    else {
                        for(int i=Math.Max(first,from+1);i<last;i++) if((line[i]==';' || line[i]=='#') && Char.IsWhiteSpace(line[i-1])) { last=i; break; }
                        while(last>first && Char.IsWhiteSpace(line[last-1])) last--;
                        // Nothing there yet: right after the =, before any space and comment.
                        if(last<=first) first=last=from;
                    }
                    at=start+first; length=last-first; return true;
                }
                if(end==text.Length) break;
                start=end+1;
            }
            return false;
        }
        /// The value as `Value` finds it; null when the key is not there.
        internal static string Get(string text,string section,string key) {
            return Value(text,section,key,out int at,out int length) ? text.Substring(at,length).Trim() : null;
        }
        /// The text with only the key's value replaced: line ends, quotes and what follows the
        /// value stay as they are. Null when the key is not there.
        internal static string Change(string text,string section,string key,string value) {
            if(!Value(text,section,key,out int at,out int length)) return null;
            // An empty value after "key =" is written the way the line is: "key = value".
            bool spaced=length==0 && at>=2 && text[at-1]=='=' && text[at-2]==' ';
            return text.Substring(0,at)+(spaced ? " " : "")+value+text.Substring(at+length);
        }
        /// The text with the key set to `value`. Every other line stays as it is; a key that is
        /// not there is added at the end of its section, and the section too when it is missing.
        internal static string Set(string text,string section,string key,string value) {
            string there=Change(text,section,key,value);
            if(there!=null) return there;
            var lines=text.Split('\n').ToList();
            string now=null; int last=-1; bool seen=false;
            for(int i=0;i<lines.Count;i++) {
                if(Heading(lines[i],out string name)) { now=name; if(section!=null && In(now,section)) { seen=true; last=i; } continue; }
                if(In(now,section) && lines[i].Trim().Length>0) last=i;
            }
            string added=section==null ? key+"="+value : key+" = "+value;
            if(section==null || seen) { lines.Insert(last+1,added); if(last+2==lines.Count) lines.Add(""); }
            else {
                while(lines.Count>0 && lines[lines.Count-1].Length==0) lines.RemoveAt(lines.Count-1);
                if(lines.Count>0) lines.Add("");
                lines.Add("["+section+"]"); lines.Add(added); lines.Add("");
            }
            return String.Join("\n",lines);
        }
    }

    /// Where one multiplayer mod keeps the name it shows the other players.
    internal sealed class ModNameRule {
        internal string Mod;
        /// A variable the mod reads when the game starts, which wins over its own file.
        internal string Env;
        /// Or a key in a settings file: the file lies `Beside` the mod's placed file `Anchor`.
        internal string Anchor, Beside, Section, Key;
        /// The launcher's name as this mod accepts one; null when it cannot take it.
        internal Func<string,string> Fit;
        internal string As(string name) { return Fit==null ? name : Fit(name); }
    }

    /// The player name of Settings, given to the multiplayer mods of a profile (1.3.58).
    /// Only mods whose own source was read are here, each with where it was read, on
    /// 22 Dec 2026. Every limit found is wider than the launcher's own (1 to 15 letters,
    /// digits, spaces, - and _), except where `Fit` says otherwise. A file is changed only
    /// when the mod has made it already: none is created, since only the mod knows the rest
    /// of what belongs in it. Left out on purpose: FasterMP keeps its name in a file under
    /// %LOCALAPPDATA% that every install shares; AmericasM's place for it was not confirmed;
    /// larp-coop and SMP keep theirs in their own launchers.
    internal static class ModNames {
        internal static readonly ModNameRule[] Rules={
            // ReVIvedMP/ReVIved-MP f26e4398 client/src/core/config.rs: "Environment (the runner sets
            // these; they win over the file)", REVIVED_NAME, 1 to 24 characters.
            new ModNameRule { Mod="revivedmp", Env="REVIVED_NAME" },
            // VI-MP/VI-MP f2a8e9ad client/vimp.cpp iniText: VIMP_NAME wins over vimp.ini. With
            // neither, the mod shows the others this PC's own name (GetComputerNameA).
            new ModNameRule { Mod="vi-mp", Env="VIMP_NAME" },
            // Satanas1275/Kerosene-multiplayer 3cda8833 src/config.rs ("name" | "username") and
            // src/game.rs valid_name: 2 to 20 of A-Z a-z 0-9 _ . - (no space).
            new ModNameRule { Mod="kerosene-multiplayer", Anchor="Multi.asi", Beside="Multi/settings.ini", Key="name", Fit=name=>name.Length<2 ? null : name.Replace(' ','_') },
            // joeplenty/menyoo-dx12 1590bf0d src/config.rs ("coop","player_name"): at most 24 bytes.
            // The mod makes menyooConfig.ini at its first start (docs/INSTALL.md).
            new ModNameRule { Mod="menyoo-dx12", Anchor="MenyooDX12.dll", Beside="menyooStuff/menyooConfig.ini", Section="coop", Key="player_name" },
            // Brody987/duomp fdc23ddf src/plugin.rs Settings::load and src/update.rs:
            // <the DLL's folder>\duomp\online.ini, name=, the first 20 printable ASCII characters.
            new ModNameRule { Mod="verity-online", Anchor="duomp.dll", Beside="duomp/online.ini", Key="name" },
        };
        internal static ModNameRule For(string mod) { return Rules.FirstOrDefault(x=>x.Mod==mod); }
        /// Variables for the game's start: one for each mod that is on and reads its name from one.
        internal static Dictionary<string,string> Environment(ModProfile p,string name) {
            var set=new Dictionary<string,string>(StringComparer.OrdinalIgnoreCase);
            name=Launcher.UsableName(name);
            if(p==null || String.IsNullOrEmpty(name)) return set;
            foreach(var rule in Rules.Where(x=>x.Env!=null)) {
                var mod=p.Find(rule.Mod); string fits=rule.As(name);
                if(mod!=null && mod.Enabled && fits!=null) set[rule.Env]=fits;
            }
            return set;
        }
    }

    internal sealed partial class ModStore {
        /// The settings file that holds `rule`'s name in this profile, wherever the mod's files
        /// were placed (mods\ or plugins\); null when the mod is not placed or keeps no file.
        internal string NamePlace(ModProfile p,ModNameRule rule) {
            if(rule.Anchor==null) return null;
            lock(gate) {
                foreach(var pair in Placed(p.Id).Where(x=>x.Value.Mod==rule.Mod)) {
                    int cut=pair.Key.LastIndexOf('/');
                    if(!pair.Key.Substring(cut+1).Equals(rule.Anchor,StringComparison.OrdinalIgnoreCase)) continue;
                    string place=pair.Key.Substring(0,cut+1)+rule.Beside;
                    return ModPaths.Safe(place) ? place : null;
                }
                return null;
            }
        }
        /// The name the mod's file holds now; null without the file or the key.
        internal string ReadName(ModProfile p,ModNameRule rule) {
            lock(gate) {
                string place=NamePlace(p,rule); if(place==null) return null;
                var info=new FileInfo(At(Live(p.Id),place));
                if(!Plain(info) || info.Length>ConfigLimit) return null;
                try { return ModIni.Get(ModConfigText.Decode(File.ReadAllBytes(info.FullName)).Text,rule.Section,rule.Key); }
                catch(InvalidDataException) { return null; }
            }
        }
        /// Sets the name in the mod's file. False when there is nothing to do: no such file yet,
        /// a name the mod cannot take, or the file says it already. Only the name's characters
        /// change, so no version is kept in config-backups\; and a shipped file nobody had changed
        /// still counts as unchanged, or an update of the mod would leave its new settings beside
        /// the old ones for everyone with a name. Unless nothing would write it again (`again` is
        /// false: the switch for mods' names is off): then the name is the player's own change,
        /// and is kept over an update and while the mod is off, like any other.
        internal bool WriteName(ModProfile p,ModNameRule rule,string name,bool again=true) {
            lock(gate) {
                string place=NamePlace(p,rule), fits=rule.As(name);
                if(place==null || fits==null) return false;
                string file=At(Live(p.Id),place); var info=new FileInfo(file);
                if(!Plain(info) || info.Length>ConfigLimit) return false;
                byte[] before=File.ReadAllBytes(file); var read=ModConfigText.Decode(before);
                if(ModIni.Get(read.Raw,rule.Section,rule.Key)==fits) return false;
                string there=ModIni.Change(read.Raw,rule.Section,rule.Key,fits);
                byte[] after=there!=null ? read.EncodeRaw(there) : read.Encode(ModIni.Set(read.Text,rule.Section,rule.Key,fits));
                if(after.AsSpan().SequenceEqual(before)) return false;
                RefuseReadOnly(file);
                Placed(p.Id).TryGetValue(place,out var placed);
                bool untouched=again && placed!=null && placed.Copy && !Changed(file,placed);
                Replace(file,after);
                if(untouched) Unchanged(p.Id,place,file,placed);
                return true;
            }
        }
        /// Before a start: every mod of the profile that is on and keeps its name in a file gets
        /// `name`. Returns the mods whose file was changed; `failed` gets those whose file could
        /// not be read or written, which keep the name they had and do not stop the others.
        internal List<string> WriteNames(ModProfile p,string name,List<string> failed=null) {
            var changed=new List<string>();
            name=Launcher.UsableName(name);
            if(name==null) return changed;
            foreach(var rule in ModNames.Rules.Where(x=>x.Anchor!=null)) {
                var mod=p.Find(rule.Mod);
                if(mod==null || !mod.Enabled) continue;
                try { if(WriteName(p,rule,name)) changed.Add(mod.Name); }
                catch(Exception e) when(ModCatalog.Ordinary(e) || e is InvalidOperationException || e is ArgumentException) { if(failed!=null) failed.Add(mod.Name); }
            }
            return changed;
        }
        /// The mods of the profile that are on and hold a name in a file of their own now. The
        /// launcher does not take it out again: only the player knows what should stand there.
        internal List<string> NamesHeld(ModProfile p) {
            var held=new List<string>();
            if(p!=null) foreach(var rule in ModNames.Rules.Where(x=>x.Anchor!=null)) {
                var mod=p.Find(rule.Mod);
                try { if(mod!=null && mod.Enabled && !String.IsNullOrEmpty(ReadName(p,rule))) held.Add(mod.Name); }
                catch(Exception e) when(ModCatalog.Ordinary(e)) { }
            }
            return held;
        }
    }

    /// The Mods page's side of the settings files of the mod it has open.
    internal sealed partial class ModManager {
        List<ModConfigFile> configs; string configPlace, configText, configProblem;

        /// Lists the open mod's settings files and reads one: `place`, or the first.
        internal void Config(string id,string place) {
            var p=Active; var list=new List<ModConfigFile>(); string text=null, problem=null;
            if(p!=null && p.Find(id)!=null) {
                try {
                    list=Store.Configs(p,id);
                    if(place==null || !list.Any(x=>x.Place==place)) place=list.Count>0 ? list[0].Place : null;
                    if(place!=null) text=Store.ReadConfig(p,id,place).Text;
                } catch(Exception e) when(ModCatalog.Ordinary(e)) { problem=e.Message; }
            } else place=null;
            lock(gate) { if(open!=id) return; configs=list; configPlace=place; configText=text; configProblem=problem; }
        }
        ModProfile ConfigProfile(string id) {
            if(running()) throw new InvalidOperationException("Close the game first: the mod may have this file open.");
            var p=Active;
            if(p==null || p.Find(id)==null) throw new InvalidOperationException("That mod is not in this profile.");
            return p;
        }
        internal void ConfigSave(string id,string place,string text) {
            if(text==null || text.Length>ModStore.ConfigLimit) throw new ArgumentException("That is too large to save here.");
            var p=ConfigProfile(id); string shown; lock(gate) shown=open==id && configPlace==place ? configText : null;
            // Written since it was opened here (the game was started in between): not replaced
            // unseen. The page keeps what was typed, so pressing Save again is a decision.
            if(shown!=null && Store.ReadConfig(p,id,place).Text!=shown) {
                Config(id,place);
                throw new InvalidOperationException("The game or the mod changed this file after you opened it. Press Save again to replace it with your text, or close this page to keep theirs.");
            }
            bool saved=Store.SaveConfig(p,id,place,text);
            Config(id,place);
            Tell(saved ? "Saved "+place.Substring(place.LastIndexOf('/')+1)+". The game reads it at its next start." : "Nothing to save: the file already says that.");
        }
        internal void ConfigDefault(string id,string place) {
            Store.DefaultConfig(ConfigProfile(id),id,place);
            Config(id,place);
            Tell("Put back "+place.Substring(place.LastIndexOf('/')+1)+" as the mod shipped it. Your version is kept in the profile's config-backups folder.");
        }
        /// Puts the player name of Settings in the mod's own settings file now.
        internal void ConfigName(string id) {
            var p=ConfigProfile(id); var rule=ModNames.For(id);
            string name=Launcher.UsableName(settings());
            if(rule==null || rule.Anchor==null) throw new InvalidOperationException("This mod keeps no name in a settings file.");
            if(name==null) throw new InvalidOperationException("Set your player name first: Settings, Launch.");
            if(rule.As(name)==null) throw new InvalidOperationException("This mod does not take a name that short.");
            string place=Store.NamePlace(p,rule);
            if(place==null || !File.Exists(Path.Combine(Store.Live(p.Id),place.Replace('/','\\')))) throw new InvalidOperationException("The mod has not made its settings file yet. Start the game with it once, then try again.");
            bool wrote=Store.WriteName(p,rule,name,settings().NameInMods);
            string open; lock(gate) open=configPlace;
            Config(id,open);
            Tell(wrote ? "The mod now shows you as "+rule.As(name)+"." : "The mod already has that name.");
        }
        /// For Detail: the settings files, once the page has asked for them, and how the mod
        /// gets the player's name, if it is one whose way of keeping it is known.
        object ConfigView(string id,ModProfile p) {
            var s=settings(); string name=Launcher.UsableName(s);
            var rule=ModNames.For(id); object names=null;
            if(rule!=null && p!=null && p.Find(id)!=null) {
                string place=rule.Anchor==null ? null : Store.NamePlace(p,rule), fits=name==null ? null : rule.As(name);
                names=new { variable=rule.Env, place, now=rule.Anchor==null ? null : Store.ReadName(p,rule), yours=name ?? "", fits, follows=s.NameInMods };
            }
            lock(gate) return new {
                files=configs==null ? null : configs.Select(x=>new { place=x.Place, shipped=x.Shipped, changed=x.Changed, size=ModStore.Size(x.Size) }).ToArray(),
                place=configPlace, text=configText, problem=configProblem, names
            };
        }
    }
}
