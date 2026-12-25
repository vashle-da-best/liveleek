using System;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;

namespace Liveleek {
    /// Reads WebP through Windows' own picture component (WIC), which System.Drawing does not use.
    /// Its reader is the WebP Image Extension that comes with Windows 10 and 11, so no decoder ships
    /// here and Windows keeps it patched. Without it a WebP picture is left out like any broken one.
    internal static class WebP {
        [ComImport,Guid("ec5ec8a9-c395-4314-9c77-54d7a935ff70"),InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        interface IFactory {
            void CreateDecoderFromFilename();
            void CreateDecoderFromStream(System.Runtime.InteropServices.ComTypes.IStream stream,IntPtr vendor,uint options,out IDecoder decoder);
        }
        [ComImport,Guid("9edde9e7-8dee-47ea-99df-e6faf2ed44bf"),InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        interface IDecoder {
            // Placeholders keep the order of the interface's functions; only GetFrame is called.
            void QueryCapability(); void Initialize(); void GetContainerFormat(); void GetDecoderInfo(); void CopyPalette(); void GetMetadataQueryReader();
            void GetPreview(); void GetColorContexts(); void GetThumbnail(); void GetFrameCount();
            void GetFrame(uint index,out ISource frame);
        }
        [ComImport,Guid("00000120-a8f2-4877-ba0a-fd2b6645fb94"),InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
        interface ISource {
            void GetSize(out uint width,out uint height);
            void GetPixelFormat(); void GetResolution(); void CopyPalette();
            void CopyPixels(IntPtr part,uint stride,uint size,IntPtr pixels);
        }
        [DllImport("windowscodecs.dll",PreserveSig=false)] static extern void WICConvertBitmapSource(ref Guid format,ISource from,out ISource to);
        [DllImport("shlwapi.dll")] static extern System.Runtime.InteropServices.ComTypes.IStream SHCreateMemStream(byte[] data,uint size);

        internal static bool Is(byte[] b) { return b.Length>12 && b[0]=='R' && b[1]=='I' && b[2]=='F' && b[3]=='F' && b[8]=='W' && b[9]=='E' && b[10]=='B' && b[11]=='P'; }

        /// The first picture in `data`; one of more than `most` pixels is refused before it is decoded.
        internal static Bitmap Read(byte[] data,long most) {
            object factory=null, stream=null; IDecoder decoder=null; ISource frame=null, plain=null; Bitmap made=null;
            try {
                factory=Activator.CreateInstance(Type.GetTypeFromCLSID(new Guid("cacaf262-9370-4615-a13b-9f5539da4c0a"),true));
                stream=SHCreateMemStream(data,(uint)data.Length); if(stream==null) throw new IOException("The picture could not be read.");
                ((IFactory)factory).CreateDecoderFromStream((System.Runtime.InteropServices.ComTypes.IStream)stream,IntPtr.Zero,0,out decoder);
                decoder.GetFrame(0,out frame); frame.GetSize(out uint width,out uint height);
                if(width==0 || height==0 || (long)width*height>most) throw new InvalidDataException("The picture is too large.");
                var format=new Guid("6fddc324-4e03-4bfe-b185-3d77768dc910"); // 32 bits, blue first, alpha multiplied in
                WICConvertBitmapSource(ref format,frame,out plain);
                made=new Bitmap((int)width,(int)height,PixelFormat.Format32bppPArgb);
                var bits=made.LockBits(new Rectangle(0,0,made.Width,made.Height),ImageLockMode.WriteOnly,PixelFormat.Format32bppPArgb);
                try { plain.CopyPixels(IntPtr.Zero,(uint)bits.Stride,(uint)(bits.Stride*bits.Height),bits.Scan0); } finally { made.UnlockBits(bits); }
                var whole=made; made=null; return whole;
            } finally {
                made?.Dispose();
                foreach(object x in new[]{ plain, frame, decoder, stream, factory }) if(x!=null && Marshal.IsComObject(x)) Marshal.ReleaseComObject(x);
            }
        }
    }
}
