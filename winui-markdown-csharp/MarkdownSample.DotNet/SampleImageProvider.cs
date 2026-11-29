using System;
using System.IO;
using System.Net.Http;
using System.Threading.Tasks;
using Windows.Foundation;
using Windows.Storage;
using Windows.Storage.Streams;
using XamlToolkit.WinUI.Markdown;

namespace MarkdownSample.DotNet;

/// <summary>
/// Resolves <c>asset://assets/...</c> images from the app's Assets folder and downloads
/// normal HTTP images. Both Markdown controls use it, so the sample works offline for the
/// animated images.
/// </summary>
public sealed partial class SampleImageProvider : IImageProvider
{
    private static readonly HttpClient Client = new();

    public IAsyncOperation<IRandomAccessStream> GetImageAsync(Uri uri) => LoadAsync(uri).AsAsyncOperation();

    private static async Task<IRandomAccessStream> LoadAsync(Uri uri)
    {
        if (uri.Scheme == "asset")
        {
            var name = Path.GetFileName(uri.AbsolutePath);
            var path = Path.Combine(AppContext.BaseDirectory, "Assets", name);
            var file = await StorageFile.GetFileFromPathAsync(path);
            return await file.OpenReadAsync();
        }

        var stream = new InMemoryRandomAccessStream();
        try
        {
            var bytes = await Client.GetByteArrayAsync(uri);

            using (var writer = new DataWriter(stream))
            {
                writer.WriteBytes(bytes);
                await writer.StoreAsync();
                writer.DetachStream();
            }
            stream.Seek(0);
        }
        catch (Exception) { }

        return stream;
    }
}