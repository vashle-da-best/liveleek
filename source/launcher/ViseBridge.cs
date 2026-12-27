using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Liveleek {
    /// Seamless compatibility bridge between Liveleek and VISE Manager (1.3.63).
    ///
    /// VISE Manager recognises any directory containing `larp.exe`, `vise_core.dll`, `xinput1_4.dll`,
    /// or `vise-bundle.json`, persists runner paths in `%LOCALAPPDATA%\VISE\manager-settings.json`,
    /// and executes `PLAY.cmd` inside the runner directory as its #1 priority launch target.
    ///
    /// Maintaining `PLAY.cmd` (which invokes `Liveleek.exe --play`), `bin\game-dir.txt`, and a
    /// non-destructive registration entry in `manager-settings.json` lets VISE Manager discover
    /// Liveleek automatically with zero folder-picking, see the active profile's installed VISE
    /// bundle / plugins / scripts / `vise.ini`, and launch GTA VI through Liveleek's full pipeline.
    internal static class ViseBridge {
        /// Set during automated self-tests/previews so tests never touch the real %LOCALAPPDATA%\VISE file.
        internal static bool SuppressRegistration;
        internal static string DefaultSettingsPath {
            get {
                string local=Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
                return String.IsNullOrEmpty(local) ? null : Path.Combine(local,"VISE","manager-settings.json");
            }
        }
        static bool HasViseBundle(string dir) {
            if(String.IsNullOrEmpty(dir) || !Directory.Exists(dir)) return false;
            return File.Exists(Path.Combine(dir,"vise-bundle.json"))
                || File.Exists(Path.Combine(dir,"vise_core.dll"))
                || File.Exists(Path.Combine(dir,"xinput1_4.dll"));
        }
        static bool PathUnder(string path,string root) {
            if(String.IsNullOrWhiteSpace(path) || String.IsNullOrWhiteSpace(root)) return false;
            try {
                string p=Path.GetFullPath(path).TrimEnd('\\','/');
                string r=Path.GetFullPath(root).TrimEnd('\\','/');
                return p.Equals(r,StringComparison.OrdinalIgnoreCase)
                    || p.StartsWith(r+"\\",StringComparison.OrdinalIgnoreCase);
            } catch { return false; }
        }
        static bool SamePath(string a,string b) {
            if(String.IsNullOrWhiteSpace(a) || String.IsNullOrWhiteSpace(b)) return false;
            try { return Path.GetFullPath(a).TrimEnd('\\','/').Equals(Path.GetFullPath(b).TrimEnd('\\','/'),StringComparison.OrdinalIgnoreCase); }
            catch { return String.Equals(a.Trim(),b.Trim(),StringComparison.OrdinalIgnoreCase); }
        }
        static void WriteIfChanged(string path,string content) {
            try {
                Directory.CreateDirectory(Path.GetDirectoryName(path));
                if(File.Exists(path) && File.ReadAllText(path,Encoding.UTF8)==content) return;
                string tmp=path+"."+Guid.NewGuid().ToString("N")+".tmp";
                File.WriteAllText(tmp,content,new UTF8Encoding(false));
                File.Move(tmp,path,true);
            } catch(IOException) { } catch(UnauthorizedAccessException) { }
        }
        static string BuildPlayCmd(string folder,string liveleekRoot) {
            // The way from the script's own folder: cmd reads the script in an old code page, so a path
            // written out fails with an accented letter in it, and with a % sign.
            string root="%~dp0"+Path.GetRelativePath(folder,liveleekRoot);
            // VISE Manager runs PLAY.cmd via `cmd /c PLAY.cmd` and checks for a zero exit code.
            // `start ""` detaches Liveleek --play immediately so PLAY.cmd exits 0 cleanly.
            return "@echo off\r\n"
                 + "rem Managed by Liveleek so VISE Manager launches GTA VI through Liveleek.\r\n"
                 + "start \"\" /D \""+root+"\" \""+root+"\\Liveleek.exe\" --play --direct\r\n"
                 + "exit /b 0\r\n";
        }
        /// Synchronizes `PLAY.cmd`, `bin\game-dir.txt`, and VISE Manager's `manager-settings.json`
        /// for this Liveleek installation and active mod profile. Never throws on I/O errors.
        /// Pass `settingsPathOverride` in unit tests so the real `%LOCALAPPDATA%` file is untouched.
        internal static string Sync(Install install,Profile profile,ModStore store=null,string settingsPathOverride=null) {
            if(install==null || profile==null) return null;
            string root=Path.GetFullPath(install.Root).TrimEnd('\\','/');
            string binDir=Path.Combine(root,"bin");
            if(Directory.Exists(binDir)) {
                WriteIfChanged(Path.Combine(binDir,"PLAY.cmd"),BuildPlayCmd(binDir,root));
                try {
                    string gameExe=install.GameExe(profile);
                    if(!String.IsNullOrEmpty(gameExe) && File.Exists(gameExe))
                        WriteIfChanged(Path.Combine(binDir,"game-dir.txt"),Path.GetDirectoryName(gameExe)+"\r\n");
                } catch { }
            }
            string preferred=Directory.Exists(binDir) ? binDir : root;
            if(profile.ModsEnabled && !String.IsNullOrEmpty(profile.ModProfile)) {
                string live=(store ?? new ModStore(install.Root)).LiveFor(profile.ModProfile);
                if(HasViseBundle(live)) {
                    WriteIfChanged(Path.Combine(live,"PLAY.cmd"),BuildPlayCmd(live,root));
                    preferred=Path.GetFullPath(live).TrimEnd('\\','/');
                }
            }
            string settingsPath=settingsPathOverride ?? (SuppressRegistration ? null : DefaultSettingsPath);
            if(!String.IsNullOrEmpty(settingsPath)) Register(settingsPath,root,preferred);
            return preferred;
        }
        static void Register(string settingsPath,string liveleekRoot,string preferredRunner) {
            try {
                // The file is VISE Manager's own, made at its first run. Without it, or with one that cannot
                // be read, there is nothing to add to: the next start of Liveleek looks again.
                if(!File.Exists(settingsPath) || !(JsonNode.Parse(File.ReadAllText(settingsPath,Encoding.UTF8)) is JsonObject obj)) return;
                // Every other entry stays as it is, also one that is not a text; Liveleek's own is brought
                // up to date where it stands, and comes first when it is new.
                if(obj["custom_runners"]!=null && !(obj["custom_runners"] is JsonArray)) return;
                var next=new JsonArray(); var seen=new List<string>(); bool listed=false;
                foreach(var node in obj["custom_runners"] as JsonArray ?? new JsonArray()) {
                    if(!Text(node,out string s)) { next.Add(node?.DeepClone()); continue; }
                    if(s.Length==0) continue;
                    if(PathUnder(s,liveleekRoot)) { if(listed) continue; listed=true; s=preferredRunner; }
                    if(seen.Any(r=>SamePath(r,s))) continue;
                    seen.Add(s); next.Add(s);
                }
                if(!listed) next.Insert(0,preferredRunner);
                obj["custom_runners"]=next;

                bool named=Text(obj["last_runner"],out string last);
                if(obj["last_runner"]==null || named && (last.Length==0 || PathUnder(last,liveleekRoot) || !Directory.Exists(last)))
                    obj["last_runner"]=preferredRunner;

                string json=obj.ToJsonString(new JsonSerializerOptions { WriteIndented=true })+"\r\n";
                WriteIfChanged(settingsPath,json);
            } catch(Exception e) when(!(e is OutOfMemoryException)) { } // another program's file never stops Liveleek
        }
        static bool Text(JsonNode node,out string text) {
            text=null; bool found=node is JsonValue value && value.TryGetValue(out text);
            text=(text ?? "").Trim(); return found;
        }
    }
}
