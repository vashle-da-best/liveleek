using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Security.Cryptography;
using System.Text.RegularExpressions;

namespace Liveleek {
    internal static class PackageUpdate {
        internal sealed class Manifest {
            public Manifest() {}
            public string Product { get; set; }
            public string TargetVersion { get; set; }
            public string BaseArchive { get; set; }
            public string BaseLauncher { get; set; }
            public string TargetLauncher { get; set; }
            public Entry[] Files { get; set; }
        }
        // Format 2 ("update-manifest-any.json"): the complete managed file set of the target version.
        // It needs no base version: files whose hash differs are replaced, and files under the
        // package folders that the target does not list are removed. Every replaced or removed
        // file is moved into the rollback folder first, so local edits are kept there, not lost.
        internal sealed class FullManifest {
            public FullManifest() {}
            public int Format { get; set; }
            public string Product { get; set; }
            public string TargetVersion { get; set; }
            public string TargetLauncher { get; set; }
            public Entry[] Files { get; set; }
        }
        internal const string AnyVersionManifest="update-manifest-any.json";
        internal sealed class Entry {
            public Entry() {}
            public string Path { get; set; }
            public string Before { get; set; }
            public string After { get; set; }
        }
        sealed class Change {
            public string Destination, Backup, Before, After;
            public ZipArchiveEntry Source;
        }
        internal sealed class Result {
            public int Updated, Pruned;
            public string Version, Backup;
        }
        internal sealed class RuntimeConflict : InvalidOperationException {
            internal readonly string InstalledHash;
            internal RuntimeConflict(string installedHash)
                : base("Local changes found in bin/larp.exe. No package files were changed.") {
                InstalledHash=installedHash;
            }
        }

        static readonly HashSet<string> PackageFiles = new HashSet<string>(StringComparer.OrdinalIgnoreCase) {
            "Liveleek.exe", "BUILD.txt", "README.md", "controls.example.ini", "SystemSetup.ps1",
            "bin/larp.exe", "bin/SDL3.dll", "bin/msvcp140.dll", "bin/vcruntime140.dll", "bin/vcruntime140_1.dll"
        };
        static readonly string[] PackageFolders = {
            "source/", "licenses/", "bin/shader-replace/", "bin/D3D12/", "assets/"
        };
        static readonly Regex Digest = new Regex(@"\A[0-9a-fA-F]{64}\z", RegexOptions.CultureInvariant);
        static readonly Regex DeviceName = new Regex(@"\A(?:CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(?:\.|\z)", RegexOptions.IgnoreCase);
        internal static bool ValidChecksum(string value) { return value!=null && Digest.IsMatch(value); }
        static bool Same(string left,string right) { return String.Equals(left,right,StringComparison.OrdinalIgnoreCase); }

        internal static string Hash(Stream stream) {
            using(var hash=SHA256.Create()) return BitConverter.ToString(hash.ComputeHash(stream)).Replace("-","").ToLowerInvariant();
        }
        static string HashFile(string path) {
            if(Directory.Exists(path)) throw new IOException("Expected a file at "+path);
            if(!File.Exists(path)) return null;
            using(var file=File.OpenRead(path)) return Hash(file);
        }
        static string CheckedPath(string root,string relative) {
            string path=root;
            foreach(string name in relative.Split('/')) {
                if(String.IsNullOrWhiteSpace(name) || name.EndsWith(".") || name.EndsWith(" ") ||
                    name.IndexOfAny(Path.GetInvalidFileNameChars())>=0 || DeviceName.IsMatch(name))
                    throw new InvalidDataException("Invalid update path "+relative);
                path=Path.Combine(path,name);
                if((Directory.Exists(path)||File.Exists(path)) && (File.GetAttributes(path)&FileAttributes.ReparsePoint)!=0)
                    throw new IOException("The update path uses a junction or symbolic link: "+path);
            }
            return path;
        }

        internal static Result Apply(string install,string zip,string expectedHash,Action<string> progress,
            string approvedRuntimeHash=null) {
            if(!ValidChecksum(expectedHash))
                throw new InvalidOperationException("Enter the update's published SHA-256 checksum.");
            string root=Path.GetFullPath(install);
            if(!File.Exists(CheckedPath(root,"Liveleek.exe")))
                throw new InvalidOperationException("Choose the folder that contains your installed Liveleek.exe.");
            using(var input=File.OpenRead(zip)) {
                progress("Verifying the update ZIP...");
                if(!Same(Hash(input),expectedHash)) throw new InvalidDataException("This ZIP does not match the expected SHA-256 checksum.");
                input.Position=0;
                using(var archive=new ZipArchive(input,ZipArchiveMode.Read))
                using(var gate=new FileStream(CheckedPath(root,".liveleek-update.lock"),FileMode.CreateNew,
                    FileAccess.Write,FileShare.None,1,FileOptions.DeleteOnClose)) {
                    return ApplyVerified(root,archive,progress,approvedRuntimeHash);
                }
            }
        }

        /// A program or library straight in bin/: a later version may ship one this launcher has
        /// never heard of (1.3.45's larp-compat.exe stopped every update from 1.3.43 and older).
        static readonly Regex RuntimeFile = new Regex(@"\Abin/[^/\\]+\.(?:exe|dll)\z", RegexOptions.IgnoreCase | RegexOptions.CultureInvariant);
        static bool Managed(string path) {
            return PackageFiles.Contains(path) || RuntimeFile.IsMatch(path) || PackageFolders.Any(prefix=>path.StartsWith(prefix,StringComparison.OrdinalIgnoreCase));
        }

        static ZipArchiveEntry Payload(ZipArchive archive,string path,string after) {
            var payload=archive.GetEntry("Liveleek/"+path);
            if(payload==null) throw new InvalidDataException("Update payload is missing "+path);
            using(var stream=payload.Open())
                if(!Same(Hash(stream),after)) throw new InvalidDataException("Update payload is damaged: "+path);
            return payload;
        }

        static Result ApplyVerified(string root,ZipArchive archive,Action<string> progress,string approvedRuntimeHash) {
            var any=archive.GetEntry(AnyVersionManifest);
            if(any!=null) return ApplyAnyVersion(root,archive,any,progress);
            var metadata=archive.GetEntry("update-manifest.json");
            if(metadata==null) throw new InvalidDataException("This ZIP does not contain a Liveleek update manifest.");
            Manifest manifest;
            using(var reader=new StreamReader(metadata.Open()))
                manifest=new JsonCodec().Deserialize<Manifest>(reader.ReadToEnd());
            if(manifest==null || manifest.Product!="Liveleek" || String.IsNullOrWhiteSpace(manifest.TargetVersion) ||
                !ValidChecksum(manifest.BaseLauncher) || !ValidChecksum(manifest.TargetLauncher) || manifest.Files==null)
                throw new InvalidDataException("This is not a supported Liveleek update package.");
            var launcher=manifest.Files.SingleOrDefault(entry=>Same(entry.Path,"Liveleek.exe"));
            if(launcher==null || !Same(launcher.Before,manifest.BaseLauncher) || !Same(launcher.After,manifest.TargetLauncher))
                throw new InvalidDataException("The update launcher hashes are inconsistent.");
            string installed=HashFile(CheckedPath(root,"Liveleek.exe"));
            if(!Same(installed,manifest.BaseLauncher) && !Same(installed,manifest.TargetLauncher))
                throw new InvalidOperationException("This update requires "+manifest.BaseArchive+". Use the full ZIP for a different base.");

            progress("Checking the installed package and update files...");
            string backupRoot=Path.Combine(root,"liveleek-update-backup-"+Guid.NewGuid().ToString("N"));
            var names=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var planned=new List<Change>();
            foreach(var entry in manifest.Files) {
                string path=entry.Path;
                if(String.IsNullOrWhiteSpace(path) || !names.Add(path) || !Managed(path) ||
                    (entry.Before!=null && !ValidChecksum(entry.Before)) ||
                    (entry.After!=null && !ValidChecksum(entry.After)) || (entry.Before==null && entry.After==null))
                    throw new InvalidDataException("This launcher cannot install "+path+" from the update. No files were changed. Run the Liveleek hotfix or Setup from the release page instead.");
                string destination=CheckedPath(root,path);
                string before=HashFile(destination);
                ZipArchiveEntry payload=entry.After==null ? null : Payload(archive,path,entry.After);
                if(Same(before,entry.After)) continue;
                if(before!=null && !Same(before,entry.Before)) {
                    if(Same(path,"bin/larp.exe") && entry.Before!=null && payload!=null) {
                        if(!Same(before,approvedRuntimeHash)) throw new RuntimeConflict(before);
                    } else {
                        throw new InvalidOperationException("Local changes found in "+path+". No package files were changed.");
                    }
                }
                planned.Add(new Change { Destination=destination, Backup=CheckedPath(backupRoot,path),
                    Before=before, After=entry.After, Source=payload });
            }
            return Commit(planned,backupRoot,manifest.TargetVersion,progress);
        }

        static Result ApplyAnyVersion(string root,ZipArchive archive,ZipArchiveEntry metadata,Action<string> progress) {
            FullManifest manifest;
            using(var reader=new StreamReader(metadata.Open()))
                manifest=new JsonCodec().Deserialize<FullManifest>(reader.ReadToEnd());
            if(manifest==null || manifest.Format!=2 || manifest.Product!="Liveleek" ||
                String.IsNullOrWhiteSpace(manifest.TargetVersion) || !ValidChecksum(manifest.TargetLauncher) || manifest.Files==null)
                throw new InvalidDataException("This is not a supported Liveleek update package.");
            var launcher=manifest.Files.SingleOrDefault(entry=>Same(entry.Path,"Liveleek.exe"));
            if(launcher==null || !Same(launcher.After,manifest.TargetLauncher))
                throw new InvalidDataException("The update launcher hashes are inconsistent.");

            progress("Checking the installed package and update files...");
            string backupRoot=Path.Combine(root,"liveleek-update-backup-"+Guid.NewGuid().ToString("N"));
            var targets=new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            var planned=new List<Change>();
            foreach(var entry in manifest.Files) {
                string path=entry.Path;
                if(String.IsNullOrWhiteSpace(path) || !targets.Add(path) || !Managed(path) ||
                    entry.Before!=null || !ValidChecksum(entry.After))
                    throw new InvalidDataException("This launcher cannot install "+path+" from the update. No files were changed. Run the Liveleek hotfix or Setup from the release page instead.");
                string destination=CheckedPath(root,path);
                var payload=Payload(archive,path,entry.After);
                string before=HashFile(destination);
                if(Same(before,entry.After)) continue;
                planned.Add(new Change { Destination=destination, Backup=CheckedPath(backupRoot,path),
                    Before=before, After=entry.After, Source=payload });
            }
            // Files left in package folders by any older version (renamed shaders, removed sources).
            string prefix=root.TrimEnd(Path.DirectorySeparatorChar)+Path.DirectorySeparatorChar;
            foreach(string folder in PackageFolders) {
                string directory=CheckedPath(root,folder.TrimEnd('/'));
                if(!Directory.Exists(directory)) continue;
                foreach(string file in Directory.EnumerateFiles(directory,"*",SearchOption.AllDirectories)) {
                    if(!file.StartsWith(prefix,StringComparison.OrdinalIgnoreCase))
                        throw new IOException("Unexpected package file location: "+file);
                    string path=file.Substring(prefix.Length).Replace(Path.DirectorySeparatorChar,'/');
                    if(targets.Contains(path)) continue;
                    string destination=CheckedPath(root,path);
                    planned.Add(new Change { Destination=destination, Backup=CheckedPath(backupRoot,path),
                        Before=HashFile(destination), After=null, Source=null });
                }
            }
            return Commit(planned,backupRoot,manifest.TargetVersion,progress);
        }

        static Result Commit(List<Change> planned,string backupRoot,string version,Action<string> progress) {
            if(planned.Count==0) return new Result { Version=version };

            var applied=new List<Change>();
            try {
                foreach(var change in planned) {
                    if(!Same(HashFile(change.Destination),change.Before))
                        throw new IOException("File changed during update: "+change.Destination);
                    if(change.Before!=null) Directory.CreateDirectory(Path.GetDirectoryName(change.Backup));
                    if(change.Source==null) File.Move(change.Destination,change.Backup);
                    else Replace(change);
                    applied.Add(change);
                    if(!Same(HashFile(change.Destination),change.After))
                        throw new IOException("Updated file failed verification: "+change.Destination);
                    if(applied.Count==planned.Count || applied.Count%20==0)
                        progress(String.Format("Updating files ({0} / {1})...",applied.Count,planned.Count));
                }
            } catch(Exception failure) {
                var failed=new List<string>();
                for(int i=applied.Count-1;i>=0;i--) {
                    var change=applied[i];
                    try {
                        if(change.Before==null) File.Delete(change.Destination);
                        else if(File.Exists(change.Destination)) File.Replace(change.Backup,change.Destination,null);
                        else File.Move(change.Backup,change.Destination);
                    } catch { failed.Add(change.Destination); }
                }
                if(failed.Count>0)
                    throw new IOException("Update stopped. Some files could not be restored. Backups are in "+backupRoot+
                        Environment.NewLine+String.Join(Environment.NewLine,failed),failure);
                throw;
            }
            return new Result { Updated=applied.Count, Version=version, Backup=backupRoot,
                Pruned=PruneBackups(Path.GetDirectoryName(backupRoot),backupRoot) };
        }

        // Every update leaves a rollback folder and nothing removed one: 81 of them, 5.1 GB, had
        // gathered in one install by 22 December 2026. After an update that succeeded, all but the
        // newest KeptBackups go. Only folders with the exact name this file gives them, directly
        // under the install, and never one that is a link. One that cannot be removed now is
        // left for the next update.
        internal const int KeptBackups=3;
        const string BackupPrefix="liveleek-update-backup-";
        internal static bool IsBackupName(string name) {
            return name!=null && name.Length==BackupPrefix.Length+32 && name.StartsWith(BackupPrefix,StringComparison.Ordinal) &&
                name.Skip(BackupPrefix.Length).All(c=>(c>='0' && c<='9') || (c>='a' && c<='f'));
        }
        internal static int PruneBackups(string root,string newest) {
            int removed=0;
            try {
                var old=new DirectoryInfo(root).GetDirectories(BackupPrefix+"*",SearchOption.TopDirectoryOnly)
                    .Where(folder=>IsBackupName(folder.Name) && (folder.Attributes & FileAttributes.ReparsePoint)==0)
                    .OrderByDescending(folder=>String.Equals(folder.FullName,newest,StringComparison.OrdinalIgnoreCase) ? DateTime.MaxValue : folder.CreationTimeUtc)
                    .Skip(KeptBackups).ToList();
                foreach(var folder in old) {
                    try { folder.Delete(true); removed++; }
                    catch(IOException) { }
                    catch(UnauthorizedAccessException) { }
                }
            } catch(IOException) { }
            catch(UnauthorizedAccessException) { }
            return removed;
        }

        static void Replace(Change change) {
            Directory.CreateDirectory(Path.GetDirectoryName(change.Destination));
            string temp=change.Destination+"."+Guid.NewGuid().ToString("N")+".tmp";
            try {
                using(var from=change.Source.Open())
                using(var output=new FileStream(temp,FileMode.CreateNew,FileAccess.Write,FileShare.None))
                    from.CopyTo(output);
                if(change.Before==null) File.Move(temp,change.Destination);
                else File.Replace(temp,change.Destination,change.Backup);
            } finally { if(File.Exists(temp)) File.Delete(temp); }
        }

        internal static string Summary(Result result) {
            return result.Updated==0 ? "Liveleek "+result.Version+" is already installed." :
                "Updated to Liveleek "+result.Version+" ("+result.Updated+" package files)."+
                Environment.NewLine+"Rollback files: "+result.Backup+
                (result.Pruned>0 ? Environment.NewLine+"Removed "+result.Pruned+" older rollback folder"+(result.Pruned==1?"":"s")+
                    " (the newest "+KeptBackups+" are kept)." : "");
        }
    }
}
