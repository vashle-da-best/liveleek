using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;
using System.Windows.Forms;
using Microsoft.Win32;

namespace LiveleekHardware {
    internal enum GpuVendor { Unknown, Nvidia, Amd, Intel }

    internal enum GpuArchitecture {
        Unknown,
        NvidiaRtx50,
        NvidiaRtx40,
        NvidiaRtx30,
        NvidiaRtx20,
        NvidiaGtx16,
        NvidiaGtx10,
        NvidiaLegacy,
        AmdRdna4,
        AmdRdna3,
        AmdRdna2,
        AmdLegacy,
        IntelArc,
        Integrated
    }

    internal sealed class HardwareSnapshot {
        public string GpuName = "Unknown GPU";
        public GpuVendor Vendor = GpuVendor.Unknown;
        public GpuArchitecture Arch = GpuArchitecture.Unknown;
        public int VramMiB;
        public bool IsLaptopGpu;
        public bool HasHardwareRt;
        public bool SupportsDlss;
        public bool SupportsDlssFg;
        public bool SupportsDlssMfg;
        public bool SupportsHardwareOmm;
        public bool SupportsRebarGpuUpload;
        public int Bar1MiB;
        /// Relative GPU tier score (10 = GTX 1050 Ti .. 100 = RTX 5090).
        public int GpuScore;

        public string CpuName = "Unknown CPU";
        public int LogicalCores = Math.Max(1, Environment.ProcessorCount);
        public bool IsX3dCpu;
        /// 1 = legacy/entry, 2 = midrange, 3 = modern fast, 4 = high-IPC / X3D.
        public int CpuTier = 2;

        public int RamGiB;
        public int ScreenWidth = 1920;
        public int ScreenHeight = 1080;
        public int ScreenRefreshHz = 60;
        public bool DeveloperModeEnabled;
        public string DetectionSource = "Windows registry";

        public bool IsLegacyWarningGpu =>
            Arch == GpuArchitecture.NvidiaGtx10 ||
            Arch == GpuArchitecture.NvidiaGtx16 ||
            Arch == GpuArchitecture.NvidiaLegacy ||
            Arch == GpuArchitecture.AmdLegacy ||
            Arch == GpuArchitecture.Integrated ||
            (!HasHardwareRt && Arch != GpuArchitecture.Unknown);

        public string WarningMessage {
            get {
                var warnings = new List<string>();
                if (Arch == GpuArchitecture.NvidiaGtx10 || Arch == GpuArchitecture.NvidiaLegacy) {
                    warnings.Add(
                        "Legacy NVIDIA GTX 10-series / non-RT GPU detected (" + GpuName + "). " +
                        "GTA VI via Liveleek is designed for DXR 1.1 hardware ray-tracing cards (RTX 20-series / RX 6000+ or newer) and may not run great on this card. " +
                        "Low-end optimizations (Ray Tracing Off, screen-space ambient fallback, FSR upscaling, and aggressive VRAM saving) will be turned on to give it the best chance of running.");
                } else if (Arch == GpuArchitecture.NvidiaGtx16) {
                    warnings.Add(
                        "GTX 16-series GPU detected (" + GpuName + "). This card lacks hardware DXR 1.1 ray tracing, so Ray Tracing will be disabled with screen-space ambient fallback and FSR upscaling enabled. Performance may be limited in heavy open-world scenes.");
                } else if (Arch == GpuArchitecture.AmdLegacy || Arch == GpuArchitecture.Integrated || !HasHardwareRt) {
                    warnings.Add(
                        "Non-RT or integrated GPU detected (" + GpuName + "). Hardware ray tracing is unavailable, so Liveleek will apply low-end fallback optimizations; performance may be very limited.");
                }
                if (VramMiB > 0 && VramMiB < 8000) {
                    warnings.Add("Low VRAM detected (" + VramMiB + " MiB): Series S profile, texture pressure, and coarser mip limits will be enabled to avoid VRAM crashes.");
                }
                if (RamGiB > 0 && RamGiB < 16) {
                    warnings.Add("System RAM is under 16 GiB (" + RamGiB + " GiB): decoded RAM cache will be minimized and a large Windows pagefile is strongly recommended.");
                }
                if (CpuTier <= 1) {
                    warnings.Add("Older or low-core CPU detected (" + CpuName + "): background pipeline compilation threads will be reduced to avoid stutter.");
                }
                return string.Join("\n", warnings);
            }
        }

        public string SummaryLine =>
            GpuName + (VramMiB > 0 ? " (" + Math.Round(VramMiB / 1024.0, 1).ToString("0.#", CultureInfo.InvariantCulture) + " GB VRAM)" : "") +
            "  ·  " + CpuName + " (" + LogicalCores + " threads)" +
            (RamGiB > 0 ? "  ·  " + RamGiB + " GB RAM" : "") +
            "  ·  " + ScreenWidth + "×" + ScreenHeight + " @ " + ScreenRefreshHz + " Hz";
    }

    internal sealed class TargetPreset {
        public string Id;
        public string Title;
        public string Badge;
        public string Description;
        /// Hypothetical base FPS range WITHOUT Frame Generation.
        public int EstMinFps;
        public int EstMaxFps;
        public int TargetBaseFps;
        public bool Recommended;

        public string Console;
        public bool RayTracing;
        public string Resolution;
        public string TitleCap;
        public string Upscaler;
        public string Quality;
        public string DlssPreset;
        public bool RecommendRayReconstruction;
        /// "Lower texture detail when VRAM is full". On; `TextureAuto` leaves it to the runtime,
        /// which has it on for NVIDIA cards with a budget under 16 GB (up to 1.3.57 this was off
        /// for every card above 12 GB, so a 16 GB card lost its last protection).
        public bool TexturePressure;
        public bool TextureAuto;
        public string MipEviction;
        public string Warmup;
        public string StreamBudget;
        public string CardBudget;
        public Dictionary<string, string> Advanced = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);

        public string BaseFpsLabel => "~" + EstMinFps + "–" + EstMaxFps + " FPS base (est., no FG)";
    }

    internal sealed class FrameGenChoice {
        public string Id;
        public string Label;
        public string FrameGen;   // off, 2x, 3x, 4x
        public string Generator;  // dlss, fsr, mvfg
        public int Multiplier;
        public string Note;
        public bool Recommended;
        public bool NeedsDlssG;
    }

    internal sealed class WizardRecommendation {
        public HardwareSnapshot Hardware;
        public int MaxBaseFpsMin;
        public int MaxBaseFpsMax;
        public bool CanHit60Base;
        public bool CanHit30Base;
        public string CapabilityHeadline;
        public string CapabilityDetail;
        public List<TargetPreset> Presets = new List<TargetPreset>();
        public List<FrameGenChoice> FrameGenChoices = new List<FrameGenChoice>();
    }

    internal sealed class WizardSelection {
        public TargetPreset Preset;
        public FrameGenChoice FrameGen;
        public bool EnableRayReconstruction;
        public bool EnableDeveloperMode;
        public string RefreshHz;
        public string MaxFpsLimit;
    }

    internal static class HardwareAdvisor {
        const string DevModeRegPath = @"SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock";
        const string DevModeValueName = "AllowDevelopmentWithoutDevLicense";

        // ---------------------------------------------------------------- Native Win32 helpers

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Auto)]
        struct MEMORYSTATUSEX {
            public uint dwLength;
            public uint dwMemoryLoad;
            public ulong ullTotalPhys;
            public ulong ullAvailPhys;
            public ulong ullTotalPageFile;
            public ulong ullAvailPageFile;
            public ulong ullTotalVirtual;
            public ulong ullAvailVirtual;
            public ulong ullAvailExtendedVirtual;
        }
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool GlobalMemoryStatusEx(ref MEMORYSTATUSEX lpBuffer);

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Ansi)]
        struct DEVMODEA {
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)]
            public string dmDeviceName;
            public ushort dmSpecVersion, dmDriverVersion, dmSize, dmDriverExtra;
            public uint dmFields;
            public int dmPositionX, dmPositionY;
            public uint dmDisplayOrientation, dmDisplayFixedOutput;
            public short dmColor, dmDuplex, dmYResolution, dmTTOption, dmCollate;
            [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)]
            public string dmFormName;
            public ushort dmLogPixels;
            public uint dmBitsPerPel, dmPelsWidth, dmPelsHeight, dmDisplayFlags, dmDisplayFrequency;
            public uint dmICMMethod, dmICMIntent, dmMediaType, dmDitherType, dmReserved1, dmReserved2, dmPanningWidth, dmPanningHeight;
        }
        [DllImport("user32.dll", CharSet = CharSet.Ansi)]
        static extern bool EnumDisplaySettingsA(string lpszDeviceName, int iModeNum, ref DEVMODEA lpDevMode);

        // ---------------------------------------------------------------- Hardware detection

        internal static bool IsDeveloperModeEnabled() {
            try {
                using (var key = RegistryKey.OpenBaseKey(RegistryHive.LocalMachine, RegistryView.Registry64).OpenSubKey(DevModeRegPath)) {
                    object val = key?.GetValue(DevModeValueName);
                    if (val is int i) return i == 1;
                    if (val is long l) return l == 1;
                }
            } catch { }
            return false;
        }

        /// Prompts via UAC (`runas`) to enable Windows Developer Mode (sets AllowDevelopmentWithoutDevLicense=1).
        /// Returns (success, message).
        internal static (bool Ok, string Message) TryEnableDeveloperMode() {
            if (IsDeveloperModeEnabled()) return (true, "Windows Developer Mode is already enabled.");
            try {
                string args = @"add ""HKLM\" + DevModeRegPath + @""" /v " + DevModeValueName + " /t REG_DWORD /d 1 /f";
                var psi = new ProcessStartInfo("reg.exe", args) {
                    UseShellExecute = true,
                    Verb = "runas",
                    WindowStyle = ProcessWindowStyle.Hidden
                };
                using (var p = Process.Start(psi)) {
                    if (p == null) return (false, "Could not start registry elevation.");
                    p.WaitForExit(30000);
                    if (p.HasExited && p.ExitCode == 0 && IsDeveloperModeEnabled())
                        return (true, "Windows Developer Mode is on. It changes nothing by itself: it lets LARP_D3D12_BACKGROUND=0 stop the driver's background shader work.");
                    return (false, "Registry update exited with code " + (p.HasExited ? p.ExitCode.ToString(CultureInfo.InvariantCulture) : "timeout") + ". You can also enable it in Windows Settings.");
                }
            } catch (System.ComponentModel.Win32Exception ex) when (ex.NativeErrorCode == 1223) {
                return (false, "Administrator approval was declined. Developer Mode was not changed.");
            } catch (Exception ex) {
                return (false, "Could not enable Developer Mode automatically: " + ex.GetBaseException().Message);
            }
        }

        internal static void OpenDeveloperSettings() {
            try {
                Process.Start(new ProcessStartInfo("ms-settings:developers") { UseShellExecute = true })?.Dispose();
            } catch { }
        }

        /// Fast, self-contained local hardware detection (works in both Launcher and Installer).
        /// Optionally accepts DXGI adapter info from `larp.exe gpu-caps` when available.
        /// A card's name without the marks some drivers write into it: "Intel(R) Arc(TM) B580 Graphics".
        internal static string PlainName(string name) {
            return Regex.Replace(Regex.Replace(name ?? "", @"\((R|TM|C)\)|[®™©]", " ", RegexOptions.IgnoreCase), @"\s+", " ").Trim();
        }

        internal static HardwareSnapshot DetectLocal(
            string runtimeGpuName = null,
            int runtimeVramMiB = 0,
            bool runtimeGpuUpload = false,
            int runtimeBar1MiB = 0)
        {
            string gpuName = runtimeGpuName;
            int vramMiB = runtimeVramMiB;
            int bar1MiB = runtimeBar1MiB;
            string source = !string.IsNullOrWhiteSpace(runtimeGpuName) ? "LARP DXGI runtime" : "Windows registry";

            if (string.IsNullOrWhiteSpace(gpuName) || vramMiB <= 0) {
                var regGpus = ReadRegistryGpus();
                var best = regGpus
                    .OrderByDescending(g => IsDiscreteName(g.Name) ? 1 : 0)
                    .ThenByDescending(g => g.VramMiB)
                    .FirstOrDefault();
                if (best != null) {
                    if (string.IsNullOrWhiteSpace(gpuName)) gpuName = best.Name;
                    if (vramMiB <= 0) vramMiB = best.VramMiB;
                }
            }

            string cpuName = ReadCpuName();
            int ramGiB = ReadRamGiB();
            var (sw, sh, hz) = ReadPrimaryDisplay();
            bool devMode = IsDeveloperModeEnabled();

            var snap = Classify(
                gpuName ?? "Unknown GPU",
                vramMiB,
                runtimeGpuUpload,
                bar1MiB,
                cpuName,
                Environment.ProcessorCount,
                ramGiB,
                sw,
                sh,
                hz,
                devMode);
            snap.DetectionSource = source;
            return snap;
        }

        sealed class RegGpu { public string Name; public int VramMiB; }

        static List<RegGpu> ReadRegistryGpus() {
            var list = new List<RegGpu>();
            try {
                using (var cls = RegistryKey.OpenBaseKey(RegistryHive.LocalMachine, RegistryView.Registry64)
                    .OpenSubKey(@"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}")) {
                    if (cls == null) return list;
                    foreach (string sub in cls.GetSubKeyNames()) {
                        try {
                            using (var k = cls.OpenSubKey(sub)) {
                                if (k == null) continue;
                                string name = k.GetValue("DriverDesc") as string;
                                if (string.IsNullOrWhiteSpace(name)) continue;
                                if (name.StartsWith("Microsoft Basic", StringComparison.OrdinalIgnoreCase)) continue;
                                long bytes = 0;
                                object raw = k.GetValue("HardwareInformation.qwMemorySize");
                                if (raw is long l) bytes = l;
                                else if (raw is ulong ul) bytes = (long)ul;
                                else if (raw is int i) bytes = (uint)i;
                                else if (raw is byte[] b && b.Length >= 8) bytes = BitConverter.ToInt64(b, 0);
                                else if (k.GetValue("HardwareInformation.MemorySize") is int i32 && i32 > 0) bytes = (uint)i32;
                                else if (k.GetValue("HardwareInformation.MemorySize") is byte[] b4 && b4.Length >= 4) bytes = BitConverter.ToUInt32(b4, 0);
                                int mib = bytes > 0 ? (int)Math.Min(131072, bytes / (1024L * 1024L)) : 0;
                                list.Add(new RegGpu { Name = name.Trim(), VramMiB = mib });
                            }
                        } catch { }
                    }
                }
            } catch { }
            return list;
        }

        static bool IsDiscreteName(string name) {
            if (string.IsNullOrWhiteSpace(name)) return false;
            string u = name.ToUpperInvariant();
            if (u.Contains("NVIDIA") || u.Contains("GEFORCE") || u.Contains("QUADRO") || u.Contains("RTX") || u.Contains("GTX")) return true;
            if (u.Contains("RADEON RX") || u.Contains("RADEON PRO")) return true;
            if (u.Contains("ARC A") || u.Contains("ARC B")) return true;
            return false;
        }

        static string ReadCpuName() {
            try {
                using (var key = RegistryKey.OpenBaseKey(RegistryHive.LocalMachine, RegistryView.Registry64)
                    .OpenSubKey(@"HARDWARE\DESCRIPTION\System\CentralProcessor\0")) {
                    string name = key?.GetValue("ProcessorNameString") as string;
                    if (!string.IsNullOrWhiteSpace(name))
                        return Regex.Replace(name.Trim(), @"\s+", " ");
                }
            } catch { }
            return "Unknown CPU";
        }

        static int ReadRamGiB() {
            try {
                var mem = new MEMORYSTATUSEX { dwLength = (uint)Marshal.SizeOf(typeof(MEMORYSTATUSEX)) };
                if (GlobalMemoryStatusEx(ref mem) && mem.ullTotalPhys > 0)
                    return Math.Max(1, (int)Math.Round(mem.ullTotalPhys / 1073741824.0));
            } catch { }
            return 16;
        }

        static (int W, int H, int Hz) ReadPrimaryDisplay() {
            int w = 1920, h = 1080, hz = 60;
            try {
                var dm = new DEVMODEA { dmSize = (ushort)Marshal.SizeOf(typeof(DEVMODEA)) };
                if (EnumDisplaySettingsA(null, -1, ref dm)) {
                    if (dm.dmPelsWidth >= 640 && dm.dmPelsHeight >= 480) {
                        w = (int)dm.dmPelsWidth;
                        h = (int)dm.dmPelsHeight;
                    }
                    if (dm.dmDisplayFrequency >= 30 && dm.dmDisplayFrequency <= 500)
                        hz = (int)dm.dmDisplayFrequency;
                    return (w, h, hz);
                }
            } catch { }
            try {
                var bounds = Screen.PrimaryScreen?.Bounds ?? new System.Drawing.Rectangle(0, 0, 1920, 1080);
                if (bounds.Width >= 640 && bounds.Height >= 480) { w = bounds.Width; h = bounds.Height; }
            } catch { }
            return (w, h, hz);
        }

        // ---------------------------------------------------------------- Classification (pure & testable)

        internal static HardwareSnapshot Classify(
            string gpuName,
            int vramMiB,
            bool gpuUploadHeaps,
            int bar1MiB,
            string cpuName,
            int logicalCores,
            int ramGiB,
            int screenWidth,
            int screenHeight,
            int screenRefreshHz,
            bool developerMode)
        {
            var s = new HardwareSnapshot {
                GpuName = string.IsNullOrWhiteSpace(gpuName) ? "Unknown GPU" : gpuName.Trim(),
                VramMiB = vramMiB,
                SupportsRebarGpuUpload = gpuUploadHeaps,
                Bar1MiB = bar1MiB,
                CpuName = string.IsNullOrWhiteSpace(cpuName) ? "Unknown CPU" : cpuName.Trim(),
                LogicalCores = Math.Max(1, logicalCores),
                RamGiB = Math.Max(4, ramGiB),
                ScreenWidth = screenWidth >= 640 ? screenWidth : 1920,
                ScreenHeight = screenHeight >= 480 ? screenHeight : 1080,
                ScreenRefreshHz = screenRefreshHz >= 30 ? screenRefreshHz : 60,
                DeveloperModeEnabled = developerMode
            };

            string g = s.GpuName.ToUpperInvariant();
            s.IsLaptopGpu = g.Contains("LAPTOP") || g.Contains("MOBILE") || g.Contains("MAX-Q");

            // Identify GPU vendor, architecture, features, and relative score (10..100).
            if (g.Contains("NVIDIA") || g.Contains("GEFORCE") || g.Contains("RTX") || g.Contains("GTX") || g.Contains("QUADRO")) {
                s.Vendor = GpuVendor.Nvidia;
                ClassifyNvidia(s, g);
            } else if (g.Contains("AMD") || g.Contains("RADEON") || g.Contains("RX ")) {
                s.Vendor = GpuVendor.Amd;
                ClassifyAmd(s, g);
            } else if (g.Contains("INTEL") || g.Contains("ARC ")) {
                s.Vendor = GpuVendor.Intel;
                ClassifyIntel(s, g);
            } else {
                s.Vendor = GpuVendor.Unknown;
                s.Arch = GpuArchitecture.Unknown;
                s.GpuScore = s.VramMiB >= 12000 ? 55 : s.VramMiB >= 8000 ? 40 : 22;
                s.HasHardwareRt = s.VramMiB >= 8000;
            }

            if (s.IsLaptopGpu) s.GpuScore = Math.Max(10, (int)Math.Round(s.GpuScore * 0.78));
            if (s.VramMiB <= 0) s.VramMiB = GuessVramMiB(s);

            // Classify CPU tier (1..4).
            ClassifyCpu(s);
            return s;
        }

        static void ClassifyNvidia(HardwareSnapshot s, string g) {
            var rtxMatch = Regex.Match(g, @"RTX\s*(?:PRO\s*)?(\d{4})");
            if (rtxMatch.Success && int.TryParse(rtxMatch.Groups[1].Value, out int model)) {
                bool ti = Regex.IsMatch(g, @"\bTI\b");
                bool super = g.Contains("SUPER");
                s.HasHardwareRt = true;
                s.SupportsDlss = true;

                if (model >= 5000) {
                    s.Arch = GpuArchitecture.NvidiaRtx50;
                    s.SupportsDlssFg = true;
                    s.SupportsDlssMfg = true;
                    s.SupportsHardwareOmm = true;
                    s.GpuScore = model >= 5090 ? 100 :
                                 model >= 5080 ? 88 :
                                 model >= 5070 ? (ti ? 80 : 72) :
                                 model >= 5060 ? (ti ? 60 : 52) : 45;
                } else if (model >= 4000) {
                    s.Arch = GpuArchitecture.NvidiaRtx40;
                    s.SupportsDlssFg = true;
                    s.SupportsHardwareOmm = true;
                    s.GpuScore = model >= 4090 ? 94 :
                                 model >= 4080 ? (super ? 84 : 81) :
                                 model >= 4070 ? (ti && super ? 76 : ti ? 72 : super ? 68 : 63) :
                                 model >= 4060 ? (ti ? 54 : 46) : 38;
                } else if (model >= 3000) {
                    s.Arch = GpuArchitecture.NvidiaRtx30;
                    s.GpuScore = model >= 3090 ? (ti ? 74 : 70) :
                                 model >= 3080 ? (ti ? 68 : 64) :
                                 model >= 3070 ? (ti ? 58 : 54) :
                                 model >= 3060 ? (ti ? 50 : 42) : 32;
                } else {
                    s.Arch = GpuArchitecture.NvidiaRtx20;
                    s.GpuScore = model >= 2080 ? (ti ? 55 : super ? 48 : 45) :
                                 model >= 2070 ? (super ? 44 : 40) :
                                 model >= 2060 ? (super ? 38 : 34) : 30;
                }
                return;
            }

            if (g.Contains("RTX")) {
                // Workstation RTX (A4000 / A5000 / A6000 / 4000 Ada / 6000 Ada / PRO 6000)
                s.HasHardwareRt = true;
                s.SupportsDlss = true;
                bool adaOrNewer = g.Contains("ADA") || g.Contains("BLACKWELL") || g.Contains("PRO ");
                s.Arch = g.Contains("BLACKWELL") ? GpuArchitecture.NvidiaRtx50 : adaOrNewer ? GpuArchitecture.NvidiaRtx40 : GpuArchitecture.NvidiaRtx30;
                s.SupportsDlssFg = adaOrNewer;
                s.SupportsDlssMfg = g.Contains("BLACKWELL");
                s.SupportsHardwareOmm = adaOrNewer;
                s.GpuScore = s.VramMiB >= 24000 ? 85 : s.VramMiB >= 16000 ? 68 : 52;
                return;
            }

            var gtxMatch = Regex.Match(g, @"GTX\s*(\d{3,4})");
            if (gtxMatch.Success && int.TryParse(gtxMatch.Groups[1].Value, out int gtx)) {
                bool ti = Regex.IsMatch(g, @"\bTI\b");
                bool super = g.Contains("SUPER");
                s.HasHardwareRt = false;
                if (gtx >= 1600) {
                    s.Arch = GpuArchitecture.NvidiaGtx16;
                    s.GpuScore = gtx >= 1660 ? (ti || super ? 27 : 24) : 18;
                } else if (gtx >= 1000) {
                    s.Arch = GpuArchitecture.NvidiaGtx10;
                    s.GpuScore = gtx >= 1080 ? (ti ? 32 : 26) :
                                 gtx >= 1070 ? (ti ? 24 : 21) :
                                 gtx >= 1060 ? 17 : 12;
                } else {
                    s.Arch = GpuArchitecture.NvidiaLegacy;
                    s.GpuScore = 10;
                }
                return;
            }

            s.Arch = GpuArchitecture.NvidiaLegacy;
            s.GpuScore = 14;
        }

        static void ClassifyAmd(HardwareSnapshot s, string g) {
            var rxMatch = Regex.Match(g, @"RX\s*(\d{4})");
            if (rxMatch.Success && int.TryParse(rxMatch.Groups[1].Value, out int model)) {
                bool xtx = g.Contains("XTX");
                bool xt = Regex.IsMatch(g, @"\bXT\b");
                bool gre = g.Contains("GRE");
                if (model >= 9000) {
                    s.Arch = GpuArchitecture.AmdRdna4;
                    s.HasHardwareRt = true;
                    s.GpuScore = model >= 9070 ? (xt ? 76 : 68) : 56;
                } else if (model >= 7000) {
                    s.Arch = GpuArchitecture.AmdRdna3;
                    s.HasHardwareRt = true;
                    s.GpuScore = model >= 7900 ? (xtx ? 82 : xt ? 74 : gre ? 66 : 64) :
                                 model >= 7800 ? 60 :
                                 model >= 7700 ? 52 : 42;
                } else if (model >= 6000) {
                    s.Arch = GpuArchitecture.AmdRdna2;
                    s.HasHardwareRt = true;
                    s.GpuScore = model >= 6900 ? 64 :
                                 model >= 6800 ? (xt ? 60 : 54) :
                                 model >= 6700 ? (xt ? 46 : 42) :
                                 model >= 6600 ? (xt ? 38 : 34) : 26;
                } else {
                    s.Arch = GpuArchitecture.AmdLegacy;
                    s.HasHardwareRt = false;
                    s.GpuScore = model >= 5700 ? 30 : 20;
                }
                return;
            }
            if (g.Contains("GRAPHICS") || g.Contains("780M") || g.Contains("890M") || g.Contains("VEGA")) {
                s.Arch = GpuArchitecture.Integrated;
                s.HasHardwareRt = false;
                s.GpuScore = 14;
            } else {
                s.Arch = GpuArchitecture.AmdLegacy;
                s.HasHardwareRt = false;
                s.GpuScore = 18;
            }
        }

        static void ClassifyIntel(HardwareSnapshot s, string g) {
            if (g.Contains("ARC B580") || g.Contains("ARC B570")) {
                s.Arch = GpuArchitecture.IntelArc;
                s.HasHardwareRt = true;
                s.GpuScore = g.Contains("B580") ? 48 : 42;
            } else if (g.Contains("ARC A770") || g.Contains("ARC A750") || g.Contains("ARC A580")) {
                s.Arch = GpuArchitecture.IntelArc;
                s.HasHardwareRt = true;
                s.GpuScore = g.Contains("A770") ? 44 : g.Contains("A750") ? 40 : 34;
            } else {
                s.Arch = GpuArchitecture.Integrated;
                s.HasHardwareRt = false;
                s.GpuScore = 12;
            }
        }

        static int GuessVramMiB(HardwareSnapshot s) {
            switch (s.Arch) {
                case GpuArchitecture.NvidiaRtx50: return s.GpuScore >= 95 ? 32768 : s.GpuScore >= 78 ? 16384 : 12288;
                case GpuArchitecture.NvidiaRtx40: return s.GpuScore >= 90 ? 24576 : s.GpuScore >= 75 ? 16384 : s.GpuScore >= 60 ? 12288 : 8192;
                case GpuArchitecture.NvidiaRtx30: return s.GpuScore >= 70 ? 24576 : s.GpuScore >= 60 ? 10240 : 8192;
                case GpuArchitecture.NvidiaRtx20: return s.GpuScore >= 52 ? 11264 : 8192;
                case GpuArchitecture.NvidiaGtx16: return 6144;
                case GpuArchitecture.NvidiaGtx10: return s.GpuScore >= 30 ? 11264 : s.GpuScore >= 20 ? 8192 : 6144;
                case GpuArchitecture.AmdRdna4: return 16384;
                case GpuArchitecture.AmdRdna3: return s.GpuScore >= 70 ? 20480 : 12288;
                case GpuArchitecture.AmdRdna2: return s.GpuScore >= 52 ? 16384 : 8192;
                case GpuArchitecture.IntelArc: return 12288;
                default: return 8192;
            }
        }

        static void ClassifyCpu(HardwareSnapshot s) {
            string c = s.CpuName.ToUpperInvariant();
            s.IsX3dCpu = c.Contains("X3D");
            if (s.IsX3dCpu ||
                Regex.IsMatch(c, @"(9950X|9900X|9700X|7950X|7900X|7700X|14900|14700|13900|13700|ULTRA\s*[79]\s*2\d\d)")) {
                s.CpuTier = 4;
            } else if (s.LogicalCores >= 12 ||
                Regex.IsMatch(c, @"(9600X|7600|5950X|5900X|5800X|5700X|5600|14600|13600|12900|12700|12600|ULTRA\s*5)")) {
                s.CpuTier = 3;
            } else if (s.LogicalCores >= 8) {
                s.CpuTier = 2;
            } else {
                s.CpuTier = 1;
            }
        }

        // ---------------------------------------------------------------- Hypothetical FPS model & Recommendations

        /// Estimates hypothetical base FPS range (WITHOUT Frame Generation) for a given configuration.
        /// Anchored against real Liveleek data (RTX 5070 12GB + 5800X3D @ 3440x1440 RT ON DLSS Perf ≈ 28-36 fps outdoors)
        /// until real multi-GPU benchmark telemetry is collected.
        internal static (int MinFps, int MaxFps) EstimateBaseFps(
            HardwareSnapshot hw,
            string resolution,
            bool rayTracing,
            string upscaler,
            string quality)
        {
            var (rw, rh) = ParseResolution(resolution, hw.ScreenWidth, hw.ScreenHeight);
            double scale = UpscalerScale(upscaler, quality);
            double renderPixels = (rw * scale) * (rh * scale);
            // Reference anchor: 3440x1440 @ Performance (0.5x) = 1720x720 = 1,238,400 pixels.
            const double refPixels = 1720.0 * 720.0;
            double pixelFactor = Math.Pow(refPixels / Math.Max(300_000.0, renderPixels), 0.56);

            // Base GPU throughput anchored at GpuScore 72 (RTX 5070) ≈ 32 fps with RT ON at refPixels.
            double gpuFps = 32.0 * Math.Pow(Math.Max(10, hw.GpuScore) / 72.0, 1.18) * pixelFactor;

            // Hardware OMM (RTX 40/50) gives an RT traversal boost when RT is ON.
            if (rayTracing && hw.SupportsHardwareOmm) gpuFps *= 1.08;
            // Disabling RT cuts heavy BVH/GI shader cost substantially (~1.55x base FPS).
            if (!rayTracing) gpuFps *= 1.55;
            // Severe VRAM pressure penalty if VRAM < 8 GB with RT ON or high resolution.
            if (hw.VramMiB < 8000) gpuFps *= rayTracing ? 0.65 : 0.85;
            else if (hw.VramMiB < 10000 && rw >= 3440) gpuFps *= 0.88;

            // CPU ceiling (open-world driving / streaming): X3D/high-IPC reaches ~75+, midrange ~52, legacy ~34.
            double cpuCeiling = hw.CpuTier >= 4 ? 78.0 : hw.CpuTier == 3 ? 62.0 : hw.CpuTier == 2 ? 46.0 : 32.0;
            if (!rayTracing) cpuCeiling *= 1.12;

            double combined = 1.0 / (1.0 / Math.Max(8.0, gpuFps) + 1.0 / (cpuCeiling * 2.2));
            combined = Math.Min(combined, cpuCeiling);

            int low = Math.Max(10, (int)Math.Floor(combined * 0.84));
            int high = Math.Max(low + 4, (int)Math.Ceiling(combined * 1.18));
            return (low, high);
        }

        static (int W, int H) ParseResolution(string res, int fallbackW, int fallbackH) {
            if (!string.IsNullOrWhiteSpace(res)) {
                var m = Regex.Match(res, @"(\d{3,5})x(\d{3,5})", RegexOptions.IgnoreCase);
                if (m.Success && int.TryParse(m.Groups[1].Value, out int w) && int.TryParse(m.Groups[2].Value, out int h))
                    return (w, h);
            }
            return (fallbackW, fallbackH);
        }

        static double UpscalerScale(string upscaler, string quality) {
            if (string.Equals(upscaler, "off", StringComparison.OrdinalIgnoreCase)) return 1.0;
            switch ((quality ?? "performance").ToLowerInvariant()) {
                case "native": return 1.0;
                case "ultra quality": return 0.77;
                case "quality": return 0.6667;
                case "balanced": return 0.58;
                case "ultra performance": return 0.3333;
                default: return 0.5;
            }
        }

        static string BestNativeResolution(HardwareSnapshot hw) {
            // Map detected monitor resolution to clean supported presets.
            if (hw.ScreenWidth >= 5120 && hw.ScreenHeight >= 1440) return "5120x1440";
            if (hw.ScreenWidth >= 3840 && hw.ScreenHeight >= 2160) return "3840x2160";
            if (hw.ScreenWidth >= 3440 && hw.ScreenHeight >= 1440) return "3440x1440";
            if (hw.ScreenWidth >= 2560 && hw.ScreenHeight >= 1440) return "2560x1440";
            if (hw.ScreenWidth >= 2560 && hw.ScreenHeight >= 1080) return "2560x1080";
            return "1920x1080";
        }

        static string SteppedDownResolution(string nativeRes, int steps) {
            string[] ladder = { "3840x2160", "3440x1440", "2560x1440", "1920x1080", "1664x936", "1280x720" };
            int idx = Array.IndexOf(ladder, nativeRes);
            if (idx < 0) idx = 3; // 1920x1080
            int target = Math.Min(ladder.Length - 1, idx + steps);
            return ladder[target];
        }

        static int RecommendedCardBudget(int vramMiB) {
            int effective = Math.Max(4096, vramMiB);
            int reserve = effective >= 16000 ? 1800 : 1648;
            return Math.Max(2560, effective - reserve);
        }

        static int RecommendedRamCacheMiB(int ramGiB) {
            if (ramGiB >= 48) return 4096;
            if (ramGiB >= 24) return 2048;
            if (ramGiB >= 16) return 1024;
            return 512;
        }

        static Dictionary<string, string> BaseAdvancedFor(HardwareSnapshot hw, bool rayTracing, bool lowEnd) {
            var adv = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase) {
                ["LARP_DSTORAGE_ORDER"] = "oldest",
                ["LARP_INFLATE"] = "fast",
                ["LARP_DSTORAGE_RAM_CACHE_MB"] = RecommendedRamCacheMiB(hw.RamGiB).ToString(CultureInfo.InvariantCulture),
                ["LARP_DSTORAGE_CACHE_GB"] = "20",
                ["LARP_SHADER_D2"] = "1",
                ["LARP_EARLY_DEPTH_RECOVER"] = "1",
            };

            // Resizable BAR optimization
            if (hw.SupportsRebarGpuUpload) {
                adv["LARP_REBAR_FED_HEAP"] = "1";
            } else if (hw.Vendor == GpuVendor.Nvidia && hw.Bar1MiB > 256) {
                adv["LARP_CVV"] = "1";
            }

            // NVIDIA RTX 20+ / AMD RX 6000+ / Arc modern optimizations
            if (!lowEnd && hw.HasHardwareRt) {
                if (rayTracing && hw.SupportsHardwareOmm) {
                    adv["LARP_RT_OMM_REPLACE"] = "1";
                }
                if (rayTracing && hw.Vendor == GpuVendor.Nvidia) {
                    adv["LARP_RT_OWN_COMPACTION"] = "1";
                }
                if (hw.VramMiB <= 12288) {
                    adv["LARP_EARLY_MEMORY_RECLAIM"] = "1";
                    adv["LARP_TEX_TRANSIENT"] = "1";
                    adv["LARP_TEX_COMPACT"] = "1";
                }
                if (hw.CpuTier <= 1) {
                    adv["LARP_PRELOAD_THREADS"] = "low";
                }
            } else {
                // GTX 10-series / GTX 16-series / legacy non-RT compatibility & VRAM-saving mode
                adv["LARP_ALLOW_NO_RT"] = "1";
                adv["LARP_AMBIENT"] = "1";
                adv["LARP_EARLY_MEMORY_RECLAIM"] = "1";
                adv["LARP_TEX_TRANSIENT"] = "1";
                adv["LARP_TEX_COMPACT"] = "1";
                if (hw.VramMiB <= 8192) {
                    adv["LARP_TEXTURE_DETAIL"] = hw.VramMiB <= 6144 ? "1" : "full";
                }
                if (hw.CpuTier <= 2) {
                    adv["LARP_PRELOAD_THREADS"] = "low";
                }
            }

            return adv;
        }

        internal static WizardRecommendation Recommend(HardwareSnapshot hw) {
            var rec = new WizardRecommendation { Hardware = hw };
            string nativeRes = BestNativeResolution(hw);
            string upscaler = hw.SupportsDlss ? "dlss" : "fsr";
            string dlssPreset = (hw.Arch == GpuArchitecture.NvidiaRtx50 || hw.Arch == GpuArchitecture.NvidiaRtx40) ? "Automatic" : "K"; // M and L cost more on older cards
            int cardBudget = RecommendedCardBudget(hw.VramMiB);
            string streamBudget = hw.VramMiB < 10240 ? "2500" : "Automatic";
            string defaultConsole = hw.VramMiB < 10240 ? "series-s" : "series-x";

            if (hw.IsLegacyWarningGpu) {
                // GTX 10-series, GTX 16-series, legacy AMD, integrated GPUs
                string playRes = hw.VramMiB >= 8000 && hw.GpuScore >= 24 ? "1920x1080" : "1664x936";
                string playQual = hw.GpuScore >= 24 ? "performance" : "ultra performance";
                var (pMin, pMax) = EstimateBaseFps(hw, playRes, false, "fsr", playQual);
                var (uMin, uMax) = EstimateBaseFps(hw, "1280x720", false, "fsr", "ultra performance");

                rec.MaxBaseFpsMin = uMin;
                rec.MaxBaseFpsMax = uMax;
                rec.CanHit30Base = uMax >= 28;
                rec.CanHit60Base = false;
                rec.CapabilityHeadline = "Legacy / Non-RT GPU — Best-Effort ~" + pMin + "–" + pMax + " FPS base (est., no FG)";
                rec.CapabilityDetail =
                    "Hypothetical estimate without Frame Generation. Hardware ray tracing is unavailable on this card, " +
                    "so Ray Tracing will stay Off with screen-space ambient lighting and aggressive VRAM optimizations.";

                var p1 = new TargetPreset {
                    Id = "legacy-30",
                    Title = pMax >= 28 ? "30 FPS Best-Effort (RT Off)" : "Best-Effort Playable (RT Off)",
                    Badge = "Recommended for legacy GPU",
                    Description = "Series S profile, " + playRes + ", FSR " + TitleCase(playQual) + ", Ray Tracing Off + ambient fallback, VRAM protection on.",
                    EstMinFps = pMin, EstMaxFps = pMax, TargetBaseFps = 30, Recommended = true,
                    Console = "series-s", RayTracing = false, Resolution = playRes, TitleCap = "30",
                    Upscaler = "fsr", Quality = playQual, DlssPreset = "M",
                    TexturePressure = true, MipEviction = "Least recently used", Warmup = "Selective",
                    StreamBudget = hw.VramMiB <= 6144 ? "2000" : "2500",
                    CardBudget = cardBudget.ToString(CultureInfo.InvariantCulture),
                    Advanced = BaseAdvancedFor(hw, false, true)
                };
                rec.Presets.Add(p1);

                var p2Adv = BaseAdvancedFor(hw, false, true);
                p2Adv["LARP_TEXTURE_DETAIL"] = "1";
                var p2 = new TargetPreset {
                    Id = "legacy-low",
                    Title = "Ultra Low / Max Compatibility (720p, RT Off)",
                    Badge = "Lowest GPU load",
                    Description = "720p output, FSR Ultra Performance, texture detail -1 level for maximum stability on older cards.",
                    EstMinFps = uMin, EstMaxFps = uMax, TargetBaseFps = 30, Recommended = false,
                    Console = "series-s", RayTracing = false, Resolution = "1280x720", TitleCap = "30",
                    Upscaler = "fsr", Quality = "ultra performance", DlssPreset = "M",
                    TexturePressure = true, MipEviction = "Least recently used", Warmup = "Selective",
                    StreamBudget = "2000",
                    CardBudget = cardBudget.ToString(CultureInfo.InvariantCulture),
                    Advanced = p2Adv
                };
                rec.Presets.Add(p2);
            } else {
                // Modern DXR 1.1+ GPU (RTX 20/30/40/50, RX 6000/7000/9000, Intel Arc)
                // Check what the machine can hypothetically hit WITHOUT Frame Generation:
                // 1) High-FPS (60 FPS) candidate with RT ON (high-end cards) or RT OFF (upper-midrange cards)
                var (rtPerfMin, rtPerfMax) = EstimateBaseFps(hw, nativeRes, true, upscaler, "performance");
                var (rtUpMin, rtUpMax) = EstimateBaseFps(hw, nativeRes, true, upscaler, "ultra performance");
                string stepRes = SteppedDownResolution(nativeRes, 1);
                var (noRtMin, noRtMax) = EstimateBaseFps(hw, nativeRes, false, upscaler, "performance");
                var (noRtStepMin, noRtStepMax) = EstimateBaseFps(hw, stepRes, false, upscaler, "performance");

                bool can60WithRt = rtPerfMax >= 55 || rtUpMax >= 58;
                bool can60NoRt = noRtMax >= 55 || noRtStepMax >= 56;
                rec.CanHit60Base = can60WithRt || can60NoRt;
                rec.CanHit30Base = true;

                if (can60WithRt) {
                    bool usePerf = rtPerfMax >= 55;
                    string q60 = usePerf ? "performance" : "ultra performance";
                    var (f60Min, f60Max) = usePerf ? (rtPerfMin, rtPerfMax) : (rtUpMin, rtUpMax);
                    rec.MaxBaseFpsMin = f60Min;
                    rec.MaxBaseFpsMax = f60Max;
                    rec.CapabilityHeadline = "60 FPS Base Capable — up to ~" + f60Min + "–" + f60Max + " FPS (est., without FG)";
                    rec.CapabilityDetail =
                        "Your hardware is estimated to be capable of targeting 60 FPS base (without Frame Generation) with Ray Tracing enabled. " +
                        "You can also choose the 30 FPS Quality option below for sharper native/Quality rendering.";

                    rec.Presets.Add(new TargetPreset {
                        Id = "60-rt",
                        Title = "60 FPS Performance (RT On)",
                        Badge = "Recommended · 60 FPS target",
                        Description = ConsoleName(defaultConsole) + ", " + nativeRes + ", Ray Tracing On, " + upscaler.ToUpperInvariant() + " " + TitleCase(q60) + (hw.SupportsHardwareOmm ? " + Hardware OMM" : "") + ".",
                        EstMinFps = f60Min, EstMaxFps = f60Max, TargetBaseFps = 60, Recommended = true,
                        Console = defaultConsole, RayTracing = true, Resolution = nativeRes, TitleCap = "60",
                        Upscaler = upscaler, Quality = q60, DlssPreset = dlssPreset,
                        RecommendRayReconstruction = hw.SupportsDlss,
                        TexturePressure = true, TextureAuto = hw.VramMiB > 12288, MipEviction = "Least recently used", Warmup = "Selective",
                        StreamBudget = streamBudget, CardBudget = cardBudget.ToString(CultureInfo.InvariantCulture),
                        Advanced = BaseAdvancedFor(hw, true, false)
                    });

                    var (q30Min, q30Max) = EstimateBaseFps(hw, nativeRes, true, upscaler, "quality");
                    rec.Presets.Add(new TargetPreset {
                        Id = "30-quality",
                        Title = "30 FPS High Quality (RT On)",
                        Badge = "Maximum visuals",
                        Description = "Higher internal resolution (" + upscaler.ToUpperInvariant() + " Quality) with Ray Tracing On, targeting a locked 30+ FPS base before Frame Generation.",
                        EstMinFps = q30Min, EstMaxFps = q30Max, TargetBaseFps = 30, Recommended = false,
                        Console = defaultConsole, RayTracing = true, Resolution = nativeRes, TitleCap = "30",
                        Upscaler = upscaler, Quality = "quality", DlssPreset = dlssPreset,
                        RecommendRayReconstruction = hw.SupportsDlss,
                        TexturePressure = true, TextureAuto = hw.VramMiB > 12288, MipEviction = "Least recently used", Warmup = "Selective",
                        StreamBudget = streamBudget, CardBudget = cardBudget.ToString(CultureInfo.InvariantCulture),
                        Advanced = BaseAdvancedFor(hw, true, false)
                    });
                } else if (can60NoRt) {
                    bool nativeOk = noRtMax >= 55;
                    string res60 = nativeOk ? nativeRes : stepRes;
                    var (f60Min, f60Max) = nativeOk ? (noRtMin, noRtMax) : (noRtStepMin, noRtStepMax);
                    rec.MaxBaseFpsMin = f60Min;
                    rec.MaxBaseFpsMax = f60Max;
                    rec.CapabilityHeadline = "60 FPS Capable (RT Off) · ~" + rtPerfMin + "–" + rtPerfMax + " FPS with RT On (est., no FG)";
                    rec.CapabilityDetail =
                        "Hypothetical base estimates without Frame Generation: your GPU can target ~60 FPS base with Ray Tracing Off, " +
                        "or ~30+ FPS base with full Ray Tracing enabled (which pairs smoothly with Frame Generation in the next step).";

                    rec.Presets.Add(new TargetPreset {
                        Id = "30-rt",
                        Title = "30+ FPS Ray Tracing (Recommended)",
                        Badge = "Recommended · Full visuals",
                        Description = ConsoleName(defaultConsole) + ", " + nativeRes + ", Ray Tracing On, " + upscaler.ToUpperInvariant() + " Performance" + (hw.SupportsHardwareOmm ? " + Hardware OMM" : "") + ". Ideal base for Frame Generation.",
                        EstMinFps = rtPerfMin, EstMaxFps = rtPerfMax, TargetBaseFps = 30, Recommended = true,
                        Console = defaultConsole, RayTracing = true, Resolution = nativeRes, TitleCap = "60",
                        Upscaler = upscaler, Quality = "performance", DlssPreset = dlssPreset,
                        RecommendRayReconstruction = hw.SupportsDlss,
                        TexturePressure = true, TextureAuto = hw.VramMiB > 12288, MipEviction = "Least recently used", Warmup = "Selective",
                        StreamBudget = streamBudget, CardBudget = cardBudget.ToString(CultureInfo.InvariantCulture),
                        Advanced = BaseAdvancedFor(hw, true, false)
                    });

                    rec.Presets.Add(new TargetPreset {
                        Id = "60-nort",
                        Title = "60 FPS Performance (RT Off)",
                        Badge = "60 FPS base target",
                        Description = ConsoleName(defaultConsole) + ", " + res60 + ", Ray Tracing Off, " + upscaler.ToUpperInvariant() + " Performance for high native base framerate.",
                        EstMinFps = f60Min, EstMaxFps = f60Max, TargetBaseFps = 60, Recommended = false,
                        Console = defaultConsole, RayTracing = false, Resolution = res60, TitleCap = "60",
                        Upscaler = upscaler, Quality = "performance", DlssPreset = dlssPreset,
                        RecommendRayReconstruction = false,
                        TexturePressure = true, TextureAuto = hw.VramMiB > 12288, MipEviction = "Least recently used", Warmup = "Selective",
                        StreamBudget = streamBudget, CardBudget = cardBudget.ToString(CultureInfo.InvariantCulture),
                        Advanced = BaseAdvancedFor(hw, false, false)
                    });

                    var (balMin, balMax) = EstimateBaseFps(hw, nativeRes, true, upscaler, "balanced");
                    rec.Presets.Add(new TargetPreset {
                        Id = "30-fidelity",
                        Title = "30 FPS Locked Fidelity (RT On)",
                        Badge = "Higher clarity · 30 cap",
                        Description = ConsoleName(defaultConsole) + ", " + nativeRes + ", Ray Tracing On, " + upscaler.ToUpperInvariant() + " Balanced with 30 FPS title cap for steady frame pacing.",
                        EstMinFps = balMin, EstMaxFps = balMax, TargetBaseFps = 30, Recommended = false,
                        Console = defaultConsole, RayTracing = true, Resolution = nativeRes, TitleCap = "30",
                        Upscaler = upscaler, Quality = "balanced", DlssPreset = dlssPreset,
                        RecommendRayReconstruction = hw.SupportsDlss,
                        TexturePressure = true, TextureAuto = hw.VramMiB > 12288, MipEviction = "Least recently used", Warmup = "Selective",
                        StreamBudget = streamBudget, CardBudget = cardBudget.ToString(CultureInfo.InvariantCulture),
                        Advanced = BaseAdvancedFor(hw, true, false)
                    });
                } else {
                    // Hardware maxes out around 30 FPS base (e.g. RTX 2060-3060, RX 6600-6700)
                    string rtRes = hw.VramMiB < 10240 ? "1920x1080" : SteppedDownResolution(nativeRes, hw.GpuScore < 45 ? 1 : 0);
                    string rtQual = hw.GpuScore < 42 ? "ultra performance" : "performance";
                    var (r30Min, r30Max) = EstimateBaseFps(hw, rtRes, true, upscaler, rtQual);
                    var (nrMin, nrMax) = EstimateBaseFps(hw, rtRes, false, upscaler, "performance");

                    rec.MaxBaseFpsMin = nrMin;
                    rec.MaxBaseFpsMax = nrMax;
                    rec.CapabilityHeadline = "30 FPS Base Tier — est. ~" + r30Min + "–" + r30Max + " FPS RT On / ~" + nrMin + "–" + nrMax + " FPS RT Off (no FG)";
                    rec.CapabilityDetail =
                        "Hypothetical base estimate without Frame Generation: this hardware is best suited for a steady 30 FPS base target " +
                        "(matching console pacing). You can keep Ray Tracing On at 30 FPS, or turn RT Off for extra headroom.";

                    rec.Presets.Add(new TargetPreset {
                        Id = "30-rt-balanced",
                        Title = "30 FPS Balanced (RT On)",
                        Badge = "Recommended · 30 FPS target",
                        Description = ConsoleName(defaultConsole) + ", " + rtRes + ", Ray Tracing On, " + upscaler.ToUpperInvariant() + " " + TitleCase(rtQual) + ", 30 FPS cap.",
                        EstMinFps = r30Min, EstMaxFps = r30Max, TargetBaseFps = 30, Recommended = true,
                        Console = defaultConsole, RayTracing = true, Resolution = rtRes, TitleCap = "30",
                        Upscaler = upscaler, Quality = rtQual, DlssPreset = dlssPreset,
                        RecommendRayReconstruction = false,
                        TexturePressure = true, MipEviction = "Least recently used", Warmup = "Selective",
                        StreamBudget = streamBudget, CardBudget = cardBudget.ToString(CultureInfo.InvariantCulture),
                        Advanced = BaseAdvancedFor(hw, true, false)
                    });

                    rec.Presets.Add(new TargetPreset {
                        Id = "30-nort-headroom",
                        Title = "Max Smoothness (RT Off, ~" + nrMin + "–" + nrMax + " FPS est.)",
                        Badge = "Extra FPS headroom",
                        Description = ConsoleName(defaultConsole) + ", " + rtRes + ", Ray Tracing Off, " + upscaler.ToUpperInvariant() + " Performance for smoother driving and fewer dips.",
                        EstMinFps = nrMin, EstMaxFps = nrMax, TargetBaseFps = nrMax >= 45 ? 60 : 30, Recommended = false,
                        Console = defaultConsole, RayTracing = false, Resolution = rtRes, TitleCap = nrMax >= 45 ? "60" : "30",
                        Upscaler = upscaler, Quality = "performance", DlssPreset = dlssPreset,
                        RecommendRayReconstruction = false,
                        TexturePressure = true, MipEviction = "Least recently used", Warmup = "Selective",
                        StreamBudget = streamBudget, CardBudget = cardBudget.ToString(CultureInfo.InvariantCulture),
                        Advanced = BaseAdvancedFor(hw, false, false)
                    });
                }
            }

            // An entry the runtime never sees: Profile.TextureAutoKey in the launcher.
            foreach (var preset in rec.Presets)
                if (preset.TextureAuto) preset.Advanced["LIVELEEK_TEXTURE_PRESSURE"] = "auto";

            // Build Frame Generation choices (Step 3).
            rec.FrameGenChoices.Add(new FrameGenChoice {
                Id = "fg-off", Label = "Off — Base FPS only (lowest input latency)",
                FrameGen = "off", Generator = hw.SupportsDlssFg ? "dlss" : "fsr", Multiplier = 1,
                Note = "Shows true rendered frames with no interpolation latency.",
                Recommended = hw.IsLegacyWarningGpu || !hw.SupportsDlssFg
            });

            if (hw.SupportsDlssFg) {
                rec.FrameGenChoices.Add(new FrameGenChoice {
                    Id = "dlss-2x", Label = "NVIDIA DLSS Frame Generation 2x (Recommended)",
                    FrameGen = "2x", Generator = "dlss", Multiplier = 2, NeedsDlssG = true,
                    Note = "Doubles displayed smoothness on RTX 40/50 using hardware Optical Flow + Reflex.",
                    Recommended = !hw.SupportsDlssMfg || hw.ScreenRefreshHz < 120
                });
            }
            if (hw.SupportsDlssMfg) {
                rec.FrameGenChoices.Add(new FrameGenChoice {
                    Id = "dlss-3x", Label = "NVIDIA DLSS Multi Frame Generation 3x (RTX 50)",
                    FrameGen = "3x", Generator = "dlss", Multiplier = 3, NeedsDlssG = true,
                    Note = "Generates 2 frames per rendered frame for high-refresh monitors (120–144+ Hz).",
                    Recommended = false
                });
                rec.FrameGenChoices.Add(new FrameGenChoice {
                    Id = "dlss-4x", Label = "NVIDIA DLSS Multi Frame Generation 4x (RTX 50 Blackwell)",
                    FrameGen = "4x", Generator = "dlss", Multiplier = 4, NeedsDlssG = true,
                    Note = "Maximum fluidity on 144–240+ Hz displays (recommended on RTX 50 series).",
                    Recommended = hw.ScreenRefreshHz >= 120
                });
            }
            if (!hw.SupportsDlssFg) {
                rec.FrameGenChoices.Add(new FrameGenChoice {
                    Id = "fsr-2x", Label = "AMD FSR Frame Generation 2x",
                    FrameGen = "2x", Generator = "fsr", Multiplier = 2,
                    Note = "Doubles displayed framerate on AMD, Intel Arc, and RTX 20/30 cards (requires FSR DLLs).",
                    Recommended = !hw.IsLegacyWarningGpu && hw.Vendor == GpuVendor.Amd
                });
                rec.FrameGenChoices.Add(new FrameGenChoice {
                    Id = "mvfg-2x", Label = "Liveleek Built-in MVFG 2x (Any GPU)",
                    FrameGen = "2x", Generator = "mvfg", Multiplier = 2,
                    Note = "Motion-vector frame generation built into Liveleek — needs no extra DLLs.",
                    Recommended = false
                });
            }

            // Ensure exactly one FG choice is marked Recommended.
            if (!rec.FrameGenChoices.Any(f => f.Recommended) && rec.FrameGenChoices.Count > 0)
                rec.FrameGenChoices[0].Recommended = true;

            return rec;
        }

        internal static string DisplayedFpsText(TargetPreset preset, FrameGenChoice fg, int refreshHz) {
            if (preset == null) return "";
            if (fg == null || fg.Multiplier <= 1)
                return "~" + preset.EstMinFps + "–" + preset.EstMaxFps + " FPS (base, no FG)";
            // Real FG adds ~8% base overhead before multiplying.
            int lo = Math.Min(refreshHz > 0 ? refreshHz : 500, (int)Math.Round(preset.EstMinFps * 0.92 * fg.Multiplier));
            int hi = Math.Min(refreshHz > 0 ? refreshHz : 500, (int)Math.Round(preset.EstMaxFps * 0.92 * fg.Multiplier));
            return "~" + lo + "–" + hi + " FPS displayed (" + fg.FrameGen + " FG on ~" + preset.EstMinFps + "–" + preset.EstMaxFps + " base)";
        }

        internal static string RecommendedRefresh(HardwareSnapshot hw) {
            int hz = hw.ScreenRefreshHz;
            if (hz >= 24 && hz <= 500) return hz.ToString(CultureInfo.InvariantCulture);
            return "Automatic";
        }

        /// Produces a human-readable list of settings that will be written.
        internal static List<string> DescribeSelection(WizardSelection sel, HardwareSnapshot hw) {
            var lines = new List<string>();
            var p = sel.Preset;
            var fg = sel.FrameGen;
            lines.Add("Preset: " + p.Title + " (" + DisplayedFpsText(p, fg, hw.ScreenRefreshHz) + ")");
            lines.Add("Console profile: " + ConsoleName(p.Console) + "  ·  Output: " + p.Resolution + "  ·  Title cap: " + p.TitleCap + " FPS");
            lines.Add("Ray Tracing: " + (p.RayTracing ? "Enabled" : "Disabled") +
                (sel.EnableRayReconstruction && p.RayTracing && hw.SupportsDlss ? " + DLSS Ray Reconstruction" : ""));
            lines.Add("Upscaler: " + p.Upscaler.ToUpperInvariant() + " (" + TitleCase(p.Quality) + ")" +
                (p.Upscaler == "dlss" ? " · DLSS preset " + p.DlssPreset : ""));
            lines.Add("Frame Generation: " + (fg.Multiplier <= 1 ? "Off" : fg.FrameGen + " (" + fg.Generator.ToUpperInvariant() + ")"));
            lines.Add("Memory budgets: Card " + p.CardBudget + " MiB  ·  Streaming " + p.StreamBudget +
                "  ·  Texture pressure " + (p.TextureAuto ? "Automatic" : p.TexturePressure ? "On" : "Off") + "  ·  Eviction: " + p.MipEviction);
            var highlights = p.Advanced.Where(k => k.Key.StartsWith("LARP_", StringComparison.Ordinal)).OrderBy(k => k.Key, StringComparer.OrdinalIgnoreCase)
                .Select(k => k.Key + "=" + k.Value).ToList();
            lines.Add("Advanced switches (" + highlights.Count + "): " + string.Join(", ", highlights));
            lines.Add("Windows Developer Mode: " + (hw.DeveloperModeEnabled ? "Already enabled" : sel.EnableDeveloperMode ? "Will prompt to enable (Admin)" : "Unchanged"));
            return lines;
        }

        /// Writes a valid `liveleek.json` (used by Installer when applying wizard settings on fresh install or opted-in update).
        /// Preserves existing Game/Cache/Pipelines/Data/Logs/Temp/Dlss/Fsr/Controls paths if provided.
        internal static string SerializeProfileJson(
            WizardSelection sel,
            HardwareSnapshot hw,
            string gameDir,
            string cache = "cache",
            string pipelines = "",
            string data = "data",
            string logs = "logs",
            string temp = "temp",
            string dlss = "bin/dlss",
            string fsr = "bin/fsr",
            string controls = "controls.ini")
        {
            var p = sel.Preset;
            var fg = sel.FrameGen;
            string refresh = string.IsNullOrWhiteSpace(sel.RefreshHz) ? RecommendedRefresh(hw) : sel.RefreshHz;
            string maxFps = string.IsNullOrWhiteSpace(sel.MaxFpsLimit) ? "Off" : sel.MaxFpsLimit;
            bool rr = sel.EnableRayReconstruction && p.RayTracing && hw.SupportsDlss;

            var sb = new StringBuilder();
            sb.AppendLine("{");
            JsonField(sb, "Console", p.Console, true);
            JsonBool(sb, "RayTracing", p.RayTracing, true);
            JsonField(sb, "Refresh", refresh, true);
            JsonField(sb, "Resolution", p.Resolution, true);
            JsonField(sb, "TitleCap", p.TitleCap, true);
            JsonField(sb, "Upscaler", p.Upscaler, true);
            JsonField(sb, "Quality", p.Quality, true);
            JsonField(sb, "FrameGen", fg.FrameGen, true);
            JsonField(sb, "MaxFps", maxFps, true);
            JsonField(sb, "Generator", fg.Generator, true);
            JsonField(sb, "Display", "borderless", true);
            JsonField(sb, "Monitor", "Primary", true);
            JsonField(sb, "Game", gameDir ?? "", true);
            JsonField(sb, "Cache", cache ?? "cache", true);
            JsonField(sb, "Pipelines", pipelines ?? "", true);
            JsonField(sb, "Data", data ?? "data", true);
            JsonField(sb, "Logs", logs ?? "logs", true);
            JsonField(sb, "Temp", temp ?? "temp", true);
            JsonField(sb, "Dlss", dlss ?? "bin/dlss", true);
            JsonField(sb, "Fsr", fsr ?? "bin/fsr", true);
            JsonField(sb, "Controls", controls ?? "controls.ini", true);
            JsonBool(sb, "CheckUpdates", true, true);
            JsonField(sb, "SkippedUpdate", "", true);
            JsonField(sb, "StreamBudget", p.StreamBudget, true);
            JsonField(sb, "CardBudget", p.CardBudget, true);
            JsonField(sb, "Warmup", p.Warmup, true);
            JsonField(sb, "MipEviction", p.MipEviction, true);
            JsonBool(sb, "TexturePressure", p.TexturePressure, true);
            JsonField(sb, "DlssPreset", p.DlssPreset ?? "M", true);
            JsonBool(sb, "RayReconstruction", rr, true);
            sb.AppendLine("  \"Advanced\": {");
            var advList = p.Advanced.OrderBy(k => k.Key, StringComparer.OrdinalIgnoreCase).ToList();
            for (int i = 0; i < advList.Count; i++) {
                sb.Append("    \"").Append(EscapeJson(advList[i].Key)).Append("\": \"")
                  .Append(EscapeJson(advList[i].Value)).Append("\"")
                  .AppendLine(i + 1 < advList.Count ? "," : "");
            }
            sb.AppendLine("  },");
            sb.AppendLine("  \"DefaultsAdded\": 158");
            sb.AppendLine("}");
            return sb.ToString();
        }

        static void JsonField(StringBuilder sb, string key, string value, bool comma) {
            sb.Append("  \"").Append(key).Append("\": \"").Append(EscapeJson(value ?? "")).Append("\"")
              .AppendLine(comma ? "," : "");
        }
        static void JsonBool(StringBuilder sb, string key, bool value, bool comma) {
            sb.Append("  \"").Append(key).Append("\": ").Append(value ? "true" : "false")
              .AppendLine(comma ? "," : "");
        }
        static string EscapeJson(string s) {
            return (s ?? "").Replace("\\", "\\\\").Replace("\"", "\\\"").Replace("\r", "\\r").Replace("\n", "\\n").Replace("\t", "\\t");
        }

        static string ConsoleName(string c) => c == "series-s" ? "Xbox Series S" : "Xbox Series X";
        static string TitleCase(string s) {
            if (string.IsNullOrEmpty(s)) return "";
            return string.Join(" ", s.Split(' ').Select(w => w.Length > 0 ? char.ToUpperInvariant(w[0]) + w.Substring(1) : ""));
        }
    }
}
