# C# projection and sample

C#/WinRT projection and a WinUI 3 sample for `XamlToolkit.WinUI.Markdown`.
Package usage, native variants and Native AOT: [nuget/README.md](nuget/README.md).

## Run the sample

Requirements: Windows 10/11, .NET 11 SDK, the Rust toolchain and the Visual Studio C++ tools.

```powershell
dotnet build MarkdownSample.DotNet/MarkdownSample.DotNet.csproj
```

The build compiles the Rust component. Set `SkipMarkdownComponentBuild=true` to reuse an
existing build.

## Use the package

```powershell
dotnet add package XamlToolkit.WinUI.Markdown
```

```xml
<md:MarkdownTextBlock x:Name="Markdown" />
```

```csharp
Markdown.Text = "# Hello";
```

The native component requires a concrete platform (`x64`, `x86` or `ARM64`), not `AnyCPU`.