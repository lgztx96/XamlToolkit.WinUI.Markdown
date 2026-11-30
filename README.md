# XamlToolkit.WinUI.Markdown

# XamlToolkit.WinUI.Markdown

**Part of [XamlToolkit.WinUI](https://github.com/lgztx96/CommunityToolkit.WinUI)**

XamlToolkit.WinUI.Markdown is an independently maintained sub-project of [XamlToolkit.WinUI](https://github.com/lgztx96/CommunityToolkit.WinUI), providing native WinUI 3 Markdown controls implemented in Rust.

It is maintained in a separate repository with its own release cycle and NuGet package.

Two WinUI 3 Markdown controls with C#/WinRT and C++/WinRT projections:

<p align="center">
  <img src="Sample.png" alt="The Markdown for WinUI sample app" width="900" />
</p>

- **`MarkdownTextBlock`** builds a XAML element tree and is fully customizable.
- **`MarkdownView`** is a Direct2D renderer for long and streaming documents.

Both support CommonMark/GFM, tables, syntax-highlighted code, images, math, links and text
selection. Mermaid diagrams are available in the Full variant.

## Install

```powershell
dotnet add package XamlToolkit.WinUI.Markdown
```

Use a concrete platform (`x64`, `x86` or `ARM64`), not `AnyCPU`.

## Use

```xml
<Page
    xmlns:md="using:XamlToolkit.WinUI.Markdown">
    <md:MarkdownView x:Name="Markdown" />
</Page>
```

```csharp
Markdown.Text = "# Hello\n\nRendered by **XamlToolkit.WinUI.Markdown**.";
```

See the [sample and projection](winui-markdown-csharp/README.md) and the
[package documentation](winui-markdown-csharp/nuget/README.md) for variants, streaming,
custom images and platform setup.
