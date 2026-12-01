# XamlToolkit.WinUI.Markdown

Two WinUI 3 Markdown controls implemented in Rust:

- **`MarkdownTextBlock`** — XAML control with CommonMark/GFM, highlighted code, tables,
  images, math and footnotes.
- **`MarkdownView`** — Direct2D control for long and streaming documents, with links,
  images, math, text selection/copy and a UI Automation `TextPattern`.

Both raise `LinkClicked` and are regular `Microsoft.UI.Xaml.Controls.Control`s.

## Requirements

- Windows 10/11
- .NET 10 or later
- Windows App SDK 1.8
- A concrete platform (`x64`, `x86` or `arm64`); `AnyCPU` cannot select the native DLL

## Install

```powershell
dotnet add package XamlToolkit.WinUI.Markdown
```

## Quick start

```xml
<Page xmlns:md="using:XamlToolkit.WinUI.Markdown">
    <md:MarkdownTextBlock x:Name="Markdown" />
</Page>
```

```csharp
Markdown.Text = "# Hello\n\nRendered by **MarkdownTextBlock**.";
```

For streaming, use `MarkdownView`:

```xml
<md:MarkdownView x:Name="Preview" AutoScrollToEnd="True" />
```

```csharp
Preview.Reset();
await foreach (var chunk in response)
{
    Preview.Append(chunk);
}
```

`Append` coalesces UI updates and completes unfinished Markdown before rendering. `Reset`
clears the document; setting `Text` also cancels the active stream. Unsubscribe
`LinkClicked` handlers that capture the view when the page or window closes.

## Native variants

The package includes Slim and Full builds for each architecture:

- **Slim** (default) — smaller; Mermaid fences render as code blocks.
- **Full** — includes Mermaid rendering.

```xml
<PropertyGroup>
    <XamlToolkitMarkdownVariant>Full</XamlToolkitMarkdownVariant>
</PropertyGroup>
```

The managed projection supports Native AOT. C++/WinRT projects use the package's
`build/native` target and need their own Windows App SDK reference.

## Images and accessibility

Set `ImageProvider` on either control to resolve images yourself with
`IAsyncOperation<IRandomAccessStream>`.

`MarkdownView` exposes a read-only UI Automation `TextPattern` with document text,
selection, `FindText` and `ScrollIntoView`; use `MarkdownTextBlock` when a full XAML
accessibility tree is required.

## Package contents

The component winmd and theme resources, native DLLs for x64/x86/arm64, and the C#/WinRT
projection. See the sample application for complete project setup.