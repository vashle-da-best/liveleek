using System;
using System.IO;
using System.Text.Json;

namespace Liveleek {
    /// What the window remembers between starts (1.3.58): which tour was seen and where the
    /// window was. It is kept beside liveleek.json and not inside it, because a launcher older
    /// than 1.3.58 reads the profile into its own Profile type and drops what it does not know
    /// when it saves. Losing this file costs nothing but the tour being offered once more.
    internal sealed class UiState {
        /// The tour's number. Raise it when the tour changes enough to be worth showing once more.
        internal const int TourNow=1;
        /// The number of the tour last finished or skipped; 0 before any.
        public int Tour { get; set; }
        /// The version whose notes were last shown (1.3.59); null before any.
        public string NewsSeen { get; set; }
        /// The window's outer rectangle while neither maximised nor minimised, in screen pixels.
        public int Left { get; set; }
        public int Top { get; set; }
        public int Width { get; set; }
        public int Height { get; set; }
        public bool Maximized { get; set; }
        /// True puts back the window of 1.3.57 and older (fixed size, no native frame), for a PC
        /// on which the resizable frame misbehaves. Set by hand in liveleek-ui.json.
        public bool ClassicWindow { get; set; }
        /// The window's data (WebView2) goes to Liveleek's own folder and not to the one every Photino
        /// program shares: turned over each time a start that failed is tried again (FallbackBar.cs).
        public bool OwnWebFolder { get; set; }
        /// "Keep my settings" after a benchmark: for which settings on which PC (Advice.Key), newest last.
        public System.Collections.Generic.List<string> AdviceKept { get; set; }=new System.Collections.Generic.List<string>();

        internal static string FileFor(Install install) { return Path.Combine(install.Root,"liveleek-ui.json"); }
        internal bool TourDue { get { return Tour<TourNow; } }
        internal static UiState Load(Install install) {
            try {
                string file=FileFor(install);
                if(File.Exists(file)) return JsonSerializer.Deserialize<UiState>(File.ReadAllText(file),Options) ?? new UiState();
            } catch(IOException) { } catch(UnauthorizedAccessException) { } catch(JsonException) { }
            return new UiState();
        }
        /// Never fatal: a read-only folder only means the window forgets. The one entry that is
        /// set by hand is taken from the file, which may have been edited while Liveleek was open.
        internal void Save(Install install) {
            try {
                string file=FileFor(install);
                if(File.Exists(file)) { var there=JsonSerializer.Deserialize<UiState>(File.ReadAllText(file),Options); if(there!=null) ClassicWindow=there.ClassicWindow; }
            } catch(IOException) { } catch(UnauthorizedAccessException) { } catch(JsonException) { }
            try { Install.Write(FileFor(install),JsonSerializer.Serialize(this,Options)); }
            catch(IOException) { } catch(UnauthorizedAccessException) { }
        }
        static readonly JsonSerializerOptions Options=new JsonSerializerOptions { PropertyNameCaseInsensitive=true, WriteIndented=true };
    }
}
