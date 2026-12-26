using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;

namespace Liveleek {
    /// Every install method Liveleek understands, both auto-detected and selectable via the
    /// player's "Install as..." dropdown override.
    internal static class ModInstallKind {
        internal const string Auto = "auto";
        internal const string Mods = "mods";
        internal const string VisePlugin = "vise-plugin";
        internal const string ViseScript = "vise-script";
        internal const string VisePackage = "vise-package";
        internal const string Proxy = "proxy";
        internal const string ExtractRoot = "extract-root";
        internal const string ExtractMods = "extract-mods";
        internal const string ExtractPlugins = "extract-plugins";
        internal const string ExtractStream = "extract-stream";
        internal const string Companion = "companion";
        internal const string Installer = "installer";
        internal const string ServerOnly = "server-only";

        internal sealed class Option {
            internal readonly string Id, Label, Hint;
            internal Option(string id, string label, string hint) { Id = id; Label = label; Hint = hint; }
        }

        internal static readonly Option[] All = {
            new Option(Auto, "Auto-detect", "Let Liveleek inspect the release and description automatically."),
            new Option(Mods, "Runtime mod (mods/)", "Standard .asi / .dll mod loaded by Liveleek or ViceHook."),
            new Option(VisePlugin, "VISE plugin (plugins/)", "Native plugin loaded by VISE; adds VISE automatically."),
            new Option(ViseScript, "VISE Luau script (scripts/)", "Luau script loaded by VISE; adds VISE automatically."),
            new Option(VisePackage, "VISE package (packages/)", "Self-contained VISE package folder; adds VISE automatically."),
            new Option(Proxy, "Proxy DLL / ReShade add-on", "Root DLL proxy (dxgi/winmm/xinput) or ReShade .addon64 + shaders."),
            new Option(ExtractRoot, "Extract archive to profile root", "Unpacks the archive directly into the profile's live folder."),
            new Option(ExtractMods, "Extract archive to mods/", "Unpacks the archive into the profile's mods folder."),
            new Option(ExtractPlugins, "Extract archive to plugins/", "Unpacks the archive into VISE's plugins folder."),
            new Option(ExtractStream, "VFS / Texture / Stream pack", "Stages .dgtex into mods/textures/ and loose assets into mods/stream/ via VISE VFS."),
            new Option(Companion, "Companion / Pre-launch app", "External app or multiplayer launcher (e.g. 6MP) run before or instead of Play."),
            new Option(Installer, "External installer (.exe / .msi)", "Downloads & SHA-256 checks the installer; you click once to run it.")
        };

        internal static bool ValidOverride(string kind) {
            return String.IsNullOrEmpty(kind) || kind == Auto || All.Any(x => x.Id == kind);
        }
        internal static string LabelOf(string kind) {
            if(kind == ServerOnly) return "Server only";
            return All.FirstOrDefault(x => x.Id == kind)?.Label ?? "Runtime mod (mods/)";
        }
        internal static string BadgeOf(string kind) {
            switch(kind) {
                case VisePlugin: return "VISE plugin";
                case ViseScript: return "VISE script";
                case VisePackage: return "VISE package";
                case Proxy: return "Proxy / ReShade";
                case ExtractRoot: return "Profile archive";
                case ExtractMods: return "Mods archive";
                case ExtractPlugins: return "Plugins archive";
                case ExtractStream: return "Stream / Texture pack";
                case Companion: return "Companion app";
                case Installer: return "Installer";
                case ServerOnly: return "Server only";
                default: return "Runtime mod";
            }
        }
        internal static bool IsTool(string kind) { return kind == Companion || kind == Installer; }
    }

    internal sealed class ModClassification {
        internal string Kind = ModInstallKind.Mods;
        internal string Reason = "Standard Windows mod layout.";
        /// For companion apps: "handoff" (starts larp itself, e.g. 6MP) or "before" (runs before larp).
        internal string CompanionMode = "before";
        internal bool Installable = true;
        internal string Label => ModInstallKind.LabelOf(Kind);
        internal string Badge => ModInstallKind.BadgeOf(Kind);
    }

    /// 3-tier dynamic mod classifier:
    ///   1. Curated mod-recipes.json overrides
    ///   2. Release asset names & extensions (when fetched)
    ///   3. Weighted keyword/phrase scan over name, summary, README and category
    internal static class ModClassifier {
        static readonly Regex CompanionHandoff = new Regex(
            @"(?i)\b(starts?\s+the\s+game|launches?\s+(the\s+game|gta|larp|vodka)|joins?\s+dedicated\s+servers|server\s+browser|smp[\s-]*launcher|6mp|duomp\s+launcher|multiplayer\s+platform)\b",
            RegexOptions.CultureInvariant);
        static readonly Regex CompanionKw = new Regex(
            @"(?i)\b(standalone\s+launcher|own\s+launcher|companion\s+app|run\s+before\s+(the\s+game|launching|playing)|launch\s+before\s+(the\s+game|playing)|rust/tauri|tauri\s+launcher|electron\s+app|desktop\s+(app|companion|tool)|external\s+launcher)\b",
            RegexOptions.CultureInvariant);
        static readonly Regex InstallerKw = new Regex(
            @"(?i)\b(run\s+the\s+installer|setup\.exe|inno\s+setup|nsis\s+installer|install\s+wizard|\.msi\b|double[\s-]click\s+the\s+installer|windows\s+installer)\b",
            RegexOptions.CultureInvariant);
        static readonly Regex ServerOnlyKw = new Regex(
            @"(?i)\b(dedicated\s+server\s+only|server[\s-]side\s+only|server\s+only|server\s+framework|host\s+a\s+dedicated\s+server)\b",
            RegexOptions.CultureInvariant);
        static readonly Regex LinuxOnlyKw = new Regex(
            @"(?i)\b(native\s+linux\s+port|linux[\s-]only|pengvin[\s-]only)\b",
            RegexOptions.CultureInvariant);
        static readonly Regex StreamKw = new Regex(
            @"(?i)(\.dgtex\b|\bmods/stream\b|\bmods/textures\b|\bvise[\s-]vfs\b|\bvise[\s-]textures\b|\btexture\s+(pack|replacement|override)\b|\bloose\s+override)",
            RegexOptions.CultureInvariant);
        static readonly Regex ViseScriptKw = new Regex(
            @"(?i)(\.luau\b|\bscripts/|\bluau\s+script\b|\bdrop\s+into\s+scripts\b)",
            RegexOptions.CultureInvariant);
        static readonly Regex VisePluginKw = new Regex(
            @"(?i)(\bplugins/|\bvise\s+plugin\b|\bvise_plugin_init\b|\brequires?\s+vise\b|\bfor\s+vise\b|\bscripthook[\s-]*vi\b)",
            RegexOptions.CultureInvariant);
        static readonly Regex ProxyKw = new Regex(
            @"(?i)(\breshade\b|\.addon64\b|\breshade-shaders\b|\bdxgi\.dll\b|\bwinmm\.dll\b|\bdinput8\.dll\b)",
            RegexOptions.CultureInvariant);
        static readonly Regex ExtractModsKw = new Regex(
            @"(?i)\b(extract|unzip|unpack|copy|drop)\b[^.\n]{0,40}\bmods\s*(folder|directory|/)|\bvicehook\b|\.asi\b",
            RegexOptions.CultureInvariant);
        static readonly Regex InstallerAsset = new Regex(
            @"(?i)(setup|install|installer|wizard).*\.(exe|msi)$|\.msi$",
            RegexOptions.CultureInvariant);
        static readonly Regex CompanionAsset = new Regex(
            @"(?i)(launcher|client|companion|studio|manager|app|6mp|smp).*\.(exe|zip|7z|rar)$",
            RegexOptions.CultureInvariant);

        internal static ModClassification Classify(CatalogMod mod, ModRecipe recipe = null, List<ModRelease> releases = null, string readme = null) {
            var res = new ModClassification();
            if(mod == null) return res;

            // Tier 1: curated recipe
            if(recipe != null) {
                if(!String.IsNullOrEmpty(recipe.Kind) && ModInstallKind.ValidOverride(recipe.Kind) && recipe.Kind != ModInstallKind.Auto) {
                    res.Kind = recipe.Kind;
                    res.CompanionMode = String.IsNullOrEmpty(recipe.CompanionMode) ? "before" : recipe.CompanionMode;
                    res.Reason = "Curated Liveleek recipe.";
                    res.Installable = res.Kind != ModInstallKind.ServerOnly;
                    return res;
                }
                if(!String.IsNullOrEmpty(recipe.Blocked)) {
                    res.Kind = ModInstallKind.ServerOnly;
                    res.Reason = recipe.Blocked;
                    res.Installable = false;
                    return res;
                }
            }

            if(mod.Id == ModLayout.Vise) { res.Kind = ModInstallKind.ExtractRoot; res.Reason = "VISE core script & plugin loader."; return res; }
            if(mod.Id == ModLayout.ReShade || mod.Forge == "reshade" || mod.Branch != null) { res.Kind = ModInstallKind.Proxy; res.Reason = "ReShade post-processing / shaders."; return res; }

            string text = String.Join("\n", new[] { mod.Name, mod.Id, mod.Description, mod.Lead, String.IsNullOrEmpty(readme) ? mod.Body : readme, String.Join(" ", mod.Topics ?? new List<string>()) });

            // Tier 2: inspect latest release assets when available (strongest structural signal)
            var latest = releases == null ? null : (releases.FirstOrDefault(x => x.Tag == mod.Latest) ?? releases.FirstOrDefault(x => !x.Pre) ?? releases.FirstOrDefault());
            var assets = latest?.Assets?.Select(x => x.Name ?? "").Where(x => x.Length > 0).ToList() ?? new List<string>();
            if(assets.Count > 0) {
                bool hasStandard = assets.Any(a => ModAssets.Usable(a, ModInstallKind.Mods));
                bool hasExeOrMsi = assets.Any(a => a.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) || a.EndsWith(".msi", StringComparison.OrdinalIgnoreCase));
                bool hasInstallerExe = assets.Any(a => InstallerAsset.IsMatch(a));
                bool hasCompanionExe = assets.Any(a => a.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) && !InstallerAsset.IsMatch(a));

                // If release has standard mod files (.zip/.7z/.rar/.asi/.dll/.luau/.addon64) AND is NOT described as a standalone companion launcher:
                if(hasStandard && !(CompanionKw.IsMatch(text) && CompanionHandoff.IsMatch(text) && !ExtractModsKw.IsMatch(text))) {
                    if(assets.Any(a => a.EndsWith(".addon64", StringComparison.OrdinalIgnoreCase))) {
                        res.Kind = ModInstallKind.Proxy; res.Reason = "Release ships a ReShade .addon64 file."; return res;
                    }
                    if(assets.Any(a => a.EndsWith(".luau", StringComparison.OrdinalIgnoreCase)) && !assets.Any(a => a.EndsWith(".asi", StringComparison.OrdinalIgnoreCase) || a.EndsWith(".dll", StringComparison.OrdinalIgnoreCase))) {
                        res.Kind = ModInstallKind.ViseScript; res.Reason = "Release ships a VISE .luau script."; return res;
                    }
                    if(assets.Any(a => a.EndsWith(".dgtex", StringComparison.OrdinalIgnoreCase))) {
                        res.Kind = ModInstallKind.ExtractStream; res.Reason = "Release ships .dgtex textures for VISE."; return res;
                    }
                    // Could still be a zipped companion app (e.g. Tauri/Electron launcher zip)
                    if((CompanionKw.IsMatch(text) || CompanionHandoff.IsMatch(text)) && assets.All(a => CompanionAsset.IsMatch(a) || a.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) || a.EndsWith(".msi", StringComparison.OrdinalIgnoreCase)) && !ExtractModsKw.IsMatch(text)) {
                        res.Kind = ModInstallKind.Companion;
                        res.CompanionMode = CompanionHandoff.IsMatch(text) ? "handoff" : "before";
                        res.Reason = "Detected companion app from release assets and description.";
                        return res;
                    }
                } else if(hasExeOrMsi && !hasStandard) {
                    if(hasCompanionExe && (CompanionKw.IsMatch(text) || CompanionHandoff.IsMatch(text) || !hasInstallerExe)) {
                        res.Kind = ModInstallKind.Companion;
                        res.CompanionMode = CompanionHandoff.IsMatch(text) ? "handoff" : "before";
                        res.Reason = res.CompanionMode == "handoff"
                            ? "Ships as a standalone launcher (.exe) that starts the game itself."
                            : "Ships as a standalone companion program (.exe).";
                        return res;
                    }
                    res.Kind = ModInstallKind.Installer;
                    res.Reason = "Release ships as a Windows installer (.exe / .msi).";
                    return res;
                }
            }

            // Tier 3: keyword & phrase scoring (works immediately on Discover cards before fetching releases)
            if(ServerOnlyKw.IsMatch(text) && !ExtractModsKw.IsMatch(text) && !CompanionHandoff.IsMatch(text)) {
                res.Kind = ModInstallKind.ServerOnly;
                res.Reason = "Description indicates a dedicated server package rather than a game client mod.";
                res.Installable = false;
                return res;
            }
            if(LinuxOnlyKw.IsMatch(text) && !Regex.IsMatch(text, @"(?i)\bwindows\b")) {
                res.Kind = ModInstallKind.ServerOnly;
                res.Reason = "Description indicates a Linux-only build.";
                res.Installable = false;
                return res;
            }
            if(CompanionHandoff.IsMatch(text) && !ExtractModsKw.IsMatch(text)) {
                res.Kind = ModInstallKind.Companion;
                res.CompanionMode = "handoff";
                res.Reason = "Description mentions a standalone launcher that starts the game / joins servers.";
                return res;
            }
            if(CompanionKw.IsMatch(text) && !ExtractModsKw.IsMatch(text) && !VisePluginKw.IsMatch(text)) {
                res.Kind = ModInstallKind.Companion;
                res.CompanionMode = "before";
                res.Reason = "Description mentions a companion app to run before the game.";
                return res;
            }
            if(InstallerKw.IsMatch(text) && !ExtractModsKw.IsMatch(text) && !VisePluginKw.IsMatch(text) && !ViseScriptKw.IsMatch(text)) {
                res.Kind = ModInstallKind.Installer;
                res.Reason = "Description mentions running a Windows installer.";
                return res;
            }
            if(ProxyKw.IsMatch(text) && !ExtractModsKw.IsMatch(text)) {
                res.Kind = ModInstallKind.Proxy;
                res.Reason = "Description mentions ReShade or a root proxy DLL.";
                return res;
            }
            if(StreamKw.IsMatch(text) && !ExtractModsKw.IsMatch(text)) {
                res.Kind = ModInstallKind.ExtractStream;
                res.Reason = "Description mentions VISE VFS / texture / stream overrides.";
                return res;
            }
            if(ViseScriptKw.IsMatch(text) && !ExtractModsKw.IsMatch(text) && !VisePluginKw.IsMatch(text)) {
                res.Kind = ModInstallKind.ViseScript;
                res.Reason = "Description mentions a VISE Luau script.";
                return res;
            }
            if(VisePluginKw.IsMatch(text) && !ExtractModsKw.IsMatch(text)) {
                res.Kind = ModInstallKind.VisePlugin;
                res.Reason = "Description mentions a VISE plugin.";
                return res;
            }

            res.Kind = ModInstallKind.Mods;
            res.Reason = "Standard Windows mod (auto-inspects PE headers & folders on install).";
            return res;
        }
    }
}
