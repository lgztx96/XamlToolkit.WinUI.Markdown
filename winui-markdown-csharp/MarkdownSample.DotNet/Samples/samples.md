# MarkdownView

[![WinUI 3](https://img.shields.io/badge/WinUI%203-Windows%20App%20SDK-512BD4?logo=windows&logoColor=white)](https://aka.ms/windowsappsdk)
[![Direct2D](https://img.shields.io/badge/renderer-Direct2D-0A84FF)](https://learn.microsoft.com/windows/win32/direct2d/direct2d-portal)
[![DirectWrite](https://img.shields.io/badge/text-DirectWrite-6B69D6)](https://learn.microsoft.com/windows/win32/directwrite/direct-write-portal)
[![License](https://img.shields.io/badge/license-MIT-2EA043)](https://opensource.org/licenses/MIT)

**MarkdownView** is the Direct2D renderer in `XamlToolkit.WinUI.Markdown`. It turns
CommonMark and GitHub-flavored Markdown into GPU-painted text, tables, media and
diagrams inside a regular WinUI 3 control — while the same source can be rendered
through the native XAML control whenever you need customizable elements.

> Switch between **Direct2D** and **XAML** at any time from **View → Renderer**.
> The document, scroll position and selection stay where they are.

## ✨ Highlights

- **Direct2D + DirectWrite** — text is measured with `IDWriteTextLayout` and painted
  through a composition drawing surface instead of a tree of XAML elements.
- **Lazy layout** — only the visible region of a long document is measured, so a
  multi-megabyte file opens instantly and scrolls smoothly.
- **Streaming first** — `Append()` grows a document incrementally and repairs
  unclosed emphasis, code spans and links between chunks, so a partial response
  never leaks `**` or a dangling backtick into the preview.
- **Real text selection** — drag to select, copy with `Ctrl+C`, and copying a
  formula yields its TeX source rather than the rendered glyphs.
- **GitHub flavored** — tables, task lists, `==highlights==`, alerts such as
  `> [!NOTE]`, and raw-HTML README headers.
- **Rich media** — HTTP and local images, animated GIF/WebP/APNG, SVG badges,
  TeX math through `ratex`, and Mermaid diagrams in the `Full` build.

## 🏗️ How it fits together

**Markdown source** → `remend` → `md4c` → document model → lazy DirectWrite
layout → Direct2D → composition drawing surface.

The parser produces a flat document model; layout is built on demand for the
visible slice and cached as the user scrolls. Streaming re-parses only the tail,
so the measured prefix survives each `Append()`. Selection and copy read from the
document model, independent of the rendered surface.

## 🚀 Quick start

Install the package:

```bash
dotnet add package XamlToolkit.WinUI.Markdown
```

Reference the namespace and drop the control into XAML:

```xml
xmlns:md="using:XamlToolkit.WinUI.Markdown"

<md:MarkdownView
    x:Name="Preview"
    AutoScrollToEnd="True"
    IsTextSelectionEnabled="True" />
```

Then feed it Markdown from code:

```csharp
var view = new MarkdownView
{
    BaseUrl = "https://example.com/docs/",
    AutoScrollToEnd = true,
    IsTextSelectionEnabled = true,
};

view.LinkClicked += (_, args) => Debug.WriteLine(args.Uri);
view.Text = markdown;
```

## ✍️ Typography and inline formatting

**Bold**, *italic*, ~~strikethrough~~, `inline code`, [a link](https://github.com/),
and ==marked text== all share the same baseline and line height.

The Direct2D renderer also understands basic inline HTML tags such as `<mark>`,
`<b>`, `<i>`, `<code>` and `<span>`; the XAML renderer intentionally ignores raw
HTML and keeps the text it can represent. Inline highlight backgrounds are a
`MarkdownView` feature; the XAML renderer keeps `==marked text==` plain.

Images and math keep their own metrics, so a paragraph can mix `code`, $e^{i\pi}$
and **strong** text without breaking the rhythm.

Drag across this paragraph to try selection. Right-click the preview for **Copy**,
**Select all**, **Clear selection** and **Scroll to end** — or use `Ctrl+C` and
`Ctrl+A` directly.

### Heading ramp

# Heading 1
## Heading 2
### Heading 3
#### Heading 4
##### Heading 5
###### Heading 6

## 🧱 Lists, tasks and quotes

- Tight list item
- A second item with `inline code`
  - Nested item
    - Deeper item
- A third item whose text is long enough to wrap onto a second line when the
  preview is narrow

1. Ordered item
2. Another ordered item
3. A final item with a [link](https://github.com/)

- [x] Render GitHub-flavored Markdown
- [x] Keep selection and copy working while streaming
- [ ] Add more diagrams

> A quote with **emphasis**, `code`, and a nested list.
>
> - First quoted item
> - Second quoted item
>
> > A nested quote.

## 💬 Alerts

> [!NOTE]
> The accent color of each alert is fixed so notes stay blue, tips green and
> warnings amber regardless of the user's accent color.

> [!TIP]
> Enable `AutoScrollToEnd` while streaming to follow the newest text, then turn it
> off to read without the view jumping.

> [!IMPORTANT]
> Call `Append()` on the UI thread. Updates are coalesced there; setting `Text`
> replaces the document and cancels any active stream.

> [!WARNING]
> Mermaid diagrams require the `Full` build. In the `Slim` build the fenced block
> stays visible as code instead of disappearing.

> [!CAUTION]
> Very large documents are deliberately not copied into the editor. Open them with
> **Open view-only…** to feed `MarkdownView` directly.

## 📊 Tables

| Capability | MarkdownView | MarkdownTextBlock |
| --- | --- | --- |
| Long documents | Lazy layout | XAML element tree |
| Streaming | `Reset()` + `Append()` | Rebuilds elements |
| Selection | Custom, copies TeX source | Native text selection |
| Mermaid | Full build only | Optional |

Aligned cells and long names behave the same way in both renderers:

| Component | UWP | WinUI 3 | Packaging | Notes |
| --- | :--: | :--: | --- | --- |
| NonResizableWindowWhiteBorderWorkaround | ❌ | ✅ | WinRT component | A deliberately long name |
| AnotherLongComponentNameForColumnSizing | ❌ | ✅ | WinRT component | Tests column width |
| MarkdownView | — | ✅ | Rust + CsWinRT | Direct2D and lazy layout |
| MarkdownTextBlock | ✅ | ✅ | XAML | Native RichTextBlock tree |

## 💻 Code

```csharp
public sealed partial class MarkdownPane : UserControl
{
    public MarkdownPane(string markdown)
    {
        InitializeComponent();
        Preview.Text = markdown;
        Preview.LinkClicked += (_, args) => Open(args.Uri);
    }
}
```

```rust
fn render(document: &Document) {
    for block in document.blocks() {
        println!("{block:?}");
    }
}
```

```json
{
  "renderer": "MarkdownView",
  "features": ["tables", "selection", "streaming"],
  "mermaid": false
}
```

## 🖼️ Images and animation

Images can come from HTTP or from an `IImageProvider`. The sample provider resolves
`asset://assets/...` from the app folder, which keeps the animated samples offline.

![Animated GIF](asset://assets/markdown-anim.gif)

| Format | Static | Animated |
| --- | :--: | :--: |
| PNG, JPEG, BMP, ICO | ✅ | — |
| SVG (via the badge pipeline) | ✅ | — |
| GIF, WebP, APNG | ✅ | ✅ |

## 🧮 Math

Inline math fits the text flow: the mass-energy relation $E = mc^2$, a quadratic
$x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}$, and Euler's identity $e^{i\pi} + 1 = 0$.

$$
\int_0^\infty e^{-x}\,dx = 1
$$

$$
\begin{bmatrix}
a & b \\
c & d
\end{bmatrix}
\begin{bmatrix}
x \\
y
\end{bmatrix} =
\begin{bmatrix}
ax + by \\
cx + dy
\end{bmatrix}
$$

Copy a selection that contains a formula and you get its TeX source, not the
rendered glyphs.

## 🧭 Diagrams

```mermaid
flowchart LR
    Parse[Parse] --> Layout[Layout]
    Layout --> D2D[Direct2D]
    Layout --> XAML[XAML]
```

```mermaid
sequenceDiagram
    participant App
    participant View as MarkdownView
    participant Parser
    App->>View: Append(chunk)
    View->>Parser: parse pending text
    Parser-->>View: incremental blocks
    View-->>App: Text published at most once per 100 ms
```

## 🖱️ Interaction

| Input | Result |
| --- | --- |
| Drag over text | Select, with auto-scroll at the edges |
| `Ctrl` + `C` | Copy the selection |
| `Ctrl` + `A` | Select the whole document |
| Right-click | Copy, Select all, Clear selection, Scroll to end |
| Click a link | Raises `LinkClicked` and shows a hand cursor |

## ⚡ Streaming and performance

`Append()` starts an implicit stream on its first call. While a stream is open,
`Text` is published from the accumulated buffer at most once per 100 ms, and the
parser keeps the measured prefix intact.

```csharp
view.Reset();

await foreach (var chunk in response)
{
    view.Append(chunk);
}
```

- **Stable prefix** — already measured blocks are not laid out again, so long
  responses stay smooth.
- **Bounded updates** — the view batches text changes instead of rendering every
  chunk at 60 Hz.
- **Explicit reset** — `Reset()` clears the document and immediately releases its
  parsed tree, layouts and decoded assets.

## 📚 API at a glance

| Member | Kind | Summary |
| --- | --- | --- |
| `Text` | property | Replace the document and cancel the active stream |
| `BaseUrl` | property | Resolve relative links and images |
| `AutoScrollToEnd` | property | Follow content appended while streaming |
| `IsTextSelectionEnabled` | property | Turn mouse selection on or off |
| `ImageProvider` | property | Resolve remote or packaged images |
| `LinkClicked` | event | Raised when the user activates a link |
| `Append` | method | Append a chunk to the implicit stream |
| `Reset` | method | Clear the document and release resources |
| `SelectAll` | method | Select the entire document |
| `Copy` | method | Copy the current selection |
| `CanCopy` | property | Whether the current selection can be copied |
| `ClearSelection` | method | Remove the selection |
| `ScrollToEnd` | method | Jump to the last line |

## ✅ Try it

1. Pick **Start streaming** in the **Tools** menu to replay this document through
   `Reset()` and `Append()`.
2. Switch to the **XAML** renderer in **View → Renderer** and compare the layout.
3. Right-click the preview and use **Select all** → **Copy**.
4. Open several Markdown files with **File → Open File…** to see tabs in action.

---

*MarkdownView follows the control theme and the Fluent accent ramp; alerts keep
their fixed colors so they stay recognizable in every theme. Switching themes
updates the palette in place, without reloading the document.*