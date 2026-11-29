using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using System;
using System.IO;
using WinUIEditor;
using XamlToolkit.WinUI.Markdown;

namespace MarkdownSample.DotNet;

/// <summary>
/// One open document: its own editor, both renderers, preview render timer and
/// selection state. Global toggles (renderer, selection, font, wrap, base URL,
/// theme) are pushed in by the window so every tab stays consistent.
/// </summary>
public sealed partial class DocumentView : UserControl
{
    private readonly DispatcherQueueTimer _renderTimer;
    private readonly SampleImageProvider _imageProvider = new();

    private string _sourceText = "";
    private string _documentName = "";
    private string? _filePath;
    private string _baseUrl = "";
    private string _statsSummary = "0 chars · 0 lines";
    private string _caretText = "";
    private double _fontSize = 13;
    private bool _direct2D = true;
    private bool _autoScroll = true;
    private bool _textSelectionEnabled = true;
    private bool _wordWrap = true;
    private bool _editorIsSource = true;
    private bool _editorInitialized;
    private bool _highlighterAttached;
    private bool _suppressEditorModified;
    private bool _closed;
    private ElementTheme _theme = ElementTheme.Default;

    public DocumentView()
    {
        InitializeComponent();

        // Restarted on every edit: the last keystroke wins, so a document with images
        // or diagrams is not re-rendered on every character.
        _renderTimer = DispatcherQueue.CreateTimer();
        _renderTimer.Interval = TimeSpan.FromMilliseconds(100);
        _renderTimer.IsRepeating = false;
        _renderTimer.Tick += OnRenderTimerTick;

        Preview.ImageProvider = _imageProvider;
        PreviewD2D.ImageProvider = _imageProvider;

        Preview.LinkClicked += OnPreviewLinkClicked;
        PreviewD2D.LinkClicked += OnPreviewLinkClicked;

        Loaded += OnDocumentLoaded;
        Editor.Loaded += OnEditorLoaded;
        // WinUIEdit can raise these while the element tree is still switching themes.
        // Always reapply the window's requested theme so a stale event cannot win.
        Editor.DefaultColorsChanged += OnEditorDefaultColorsChanged;
        Editor.SyntaxHighlightingApplied += OnEditorSyntaxHighlightingApplied;
        Editor.ActualThemeChanged += OnEditorActualThemeChanged;

        UpdateActionState();
    }

    /// <summary>Raised when characters, lines or the caret change.</summary>
    public event EventHandler? StatsChanged;

    /// <summary>Raised when the Scintilla modify flag or the display name changes.</summary>
    public event EventHandler? DirtyChanged;

    /// <summary>Raised when the user edits the source.</summary>
    public event EventHandler? TextEdited;

    public event EventHandler<LinkClickedEventArgs>? LinkClicked;

    public event EventHandler<string>? StatusMessage;

    public string DocumentName => _documentName;

    public string? FilePath => _filePath;

    public string Text => _sourceText;

    public bool IsDirect2D => _direct2D;

    public bool IsDirty => Editor.Editor.Modify;

    public string StatusDetails => string.IsNullOrEmpty(_caretText)
        ? _statsSummary
        : $"{_statsSummary} · {_caretText}";

    public void LoadDocument(
        string markdown,
        bool viewOnly,
        string? filePath = null,
        string? documentName = null)
    {
        _renderTimer.Stop();
        _sourceText = markdown;
        _editorIsSource = !viewOnly;
        _filePath = filePath;
        _documentName = documentName
            ?? (filePath is null ? _documentName : Path.GetFileName(filePath));

        if (!viewOnly)
        {
            _suppressEditorModified = true;
            Editor.Editor.SetText(markdown);
            Editor.Editor.EmptyUndoBuffer();
            Editor.Editor.SetSavePoint();
            _suppressEditorModified = false;
        }

        Render();
        DirtyChanged?.Invoke(this, EventArgs.Empty);
    }

    public void SetFile(string path)
    {
        _filePath = path;
        _documentName = Path.GetFileName(path);
        DirtyChanged?.Invoke(this, EventArgs.Empty);
    }

    public void MarkSaved()
    {
        if (_editorIsSource)
        {
            Editor.Editor.SetSavePoint();
        }

        DirtyChanged?.Invoke(this, EventArgs.Empty);
    }

    public void SetRenderer(bool direct2D, bool publish = true)
    {
        _direct2D = direct2D;
        PreviewScroller.Visibility = direct2D ? Visibility.Collapsed : Visibility.Visible;
        PreviewD2D.Visibility = direct2D ? Visibility.Visible : Visibility.Collapsed;

        if (direct2D)
        {
            PreviewD2D.AutoScrollToEnd = _autoScroll;
        }

        if (publish)
        {
            PublishSource();
        }

        UpdateActionState();
    }

    public void SetAutoScroll(bool enabled)
    {
        _autoScroll = enabled;
        PreviewD2D.AutoScrollToEnd = enabled;
    }

    public void SetSelectionEnabled(bool enabled)
    {
        _textSelectionEnabled = enabled;
        Preview.IsTextSelectionEnabled = enabled;
        PreviewD2D.IsTextSelectionEnabled = enabled;

        if (!enabled)
        {
            PreviewD2D.ClearSelection();
        }

        UpdateActionState();
    }

    public void SetBaseUrl(string baseUrl)
    {
        _baseUrl = baseUrl;
        Preview.BaseUrl = baseUrl;
        PreviewD2D.BaseUrl = baseUrl;
    }

    public void SetFontSize(double fontSize)
    {
        _fontSize = fontSize;
        if (_editorInitialized)
        {
            ApplyEditorFontSize();
        }
    }

    public void SetPreviewFontSize(double fontSize)
    {
        Preview.FontSize = fontSize;
        PreviewD2D.FontSize = fontSize;
    }

    public void SetWordWrap(bool wrap)
    {
        _wordWrap = wrap;
        if (_editorInitialized)
        {
            ApplyEditorWrap();
        }
    }

    public void SetTheme(ElementTheme theme)
    {
        _theme = theme;
        // Do not rely on inheritance alone: TabView detaches inactive tabs, so their
        // ActualTheme can lag the window's resolved theme until they are shown again.
        if (theme != ElementTheme.Default && RequestedTheme != theme)
        {
            RequestedTheme = theme;
        }
        ApplyEditorTheme(theme);
    }

    public void SetEditorPaneVisible(bool visible)
    {
        Editor.Visibility = visible ? Visibility.Visible : Visibility.Collapsed;
        EditorColumn.Width = visible ? new GridLength(1, GridUnitType.Star) : new GridLength(0);
        EditorGap.Width = visible ? new GridLength(8) : new GridLength(0);

        if (!visible || _editorIsSource)
        {
            return;
        }

        // A view-only file was loaded without assigning the editor. Populate it now so
        // showing the editor does not lose the document.
        _editorIsSource = true;
        _renderTimer.Stop();
        _suppressEditorModified = true;
        Editor.Editor.SetText(_sourceText);
        Editor.Editor.EmptyUndoBuffer();
        Editor.Editor.SetSavePoint();
        _suppressEditorModified = false;
        UpdateStats();
    }

    public void BeginStream()
    {
        Preview.Text = "";
        PreviewD2D.Reset();
        PreviewD2D.AutoScrollToEnd = _autoScroll;
    }

    public void AppendStream(string chunk)
    {
        PreviewD2D.Append(chunk);
    }

    /// <summary>Releases event subscriptions, timers and document resources for a closed tab.</summary>
    public void Close()
    {
        if (_closed)
        {
            return;
        }

        _closed = true;
        _renderTimer.Stop();
        _renderTimer.Tick -= OnRenderTimerTick;

        Preview.LinkClicked -= OnPreviewLinkClicked;
        PreviewD2D.LinkClicked -= OnPreviewLinkClicked;
        Loaded -= OnDocumentLoaded;
        Editor.Loaded -= OnEditorLoaded;
        Editor.DefaultColorsChanged -= OnEditorDefaultColorsChanged;
        Editor.SyntaxHighlightingApplied -= OnEditorSyntaxHighlightingApplied;
        Editor.ActualThemeChanged -= OnEditorActualThemeChanged;

        if (_editorInitialized)
        {
            Editor.Editor.Modified -= OnEditorModifiedEvent;
            Editor.Editor.UpdateUI -= OnEditorUpdateUI;
            Editor.Editor.SetText("");
            Editor.Editor.EmptyUndoBuffer();
        }

        Preview.ImageProvider = null;
        PreviewD2D.ImageProvider = null;
        Preview.Text = "";
        PreviewD2D.Reset();

        _sourceText = "";
        _statsSummary = "";
        _caretText = "";

        // Detach the visual tree and drop the generated x:Name fields. A closed tab can
        // stay reachable through TabView's visual/animation state; clearing these keeps
        // the editor, renderers and their native resources collectible.
        Content = null;
        Editor = null!;
        Preview = null!;
        PreviewD2D = null!;
        PreviewScroller = null!;
        EditorColumn = null!;
        EditorGap = null!;
        SelectAllMenuItem = null!;
        CopyMenuItem = null!;
        ClearSelectionMenuItem = null!;
        ScrollEndMenuItem = null!;
    }

    private void OnEditorLoaded(object sender, RoutedEventArgs e)
    {
        if (_closed)
        {
            return;
        }

        if (_editorInitialized)
        {
            // TabView unloads the inactive tab's content. WinUIEdit can recreate its
            // default colours on the next load, so reapply the current theme here.
            ApplyEditorTheme(_theme);
            return;
        }

        _editorInitialized = true;
        Editor.Editor.Modified += OnEditorModifiedEvent;
        Editor.Editor.UpdateUI += OnEditorUpdateUI;

        ApplyEditorWrap();
        ApplyEditorFontSize();

        _highlighterAttached = ScintilluaMarkdownHighlighter.Attach(
            Editor.Editor,
            AppContext.BaseDirectory,
            out var error);
        if (!_highlighterAttached)
        {
            StatusMessage?.Invoke(this, $"Scintillua Markdown lexer unavailable: {error}");
        }

        ApplyEditorTheme(_theme);
    }

    private void OnRenderTimerTick(DispatcherQueueTimer sender, object args)
    {
        Render();
    }

    private void OnDocumentLoaded(object sender, RoutedEventArgs e)
    {
        if (_closed)
        {
            return;
        }

        ApplyEditorTheme(_theme);
    }

    private void OnPreviewLinkClicked(object? sender, LinkClickedEventArgs args)
    {
        LinkClicked?.Invoke(this, args);
    }

    private void OnEditorDefaultColorsChanged(object? sender, ElementTheme theme)
    {
        ApplyEditorTheme(_theme);
    }

    private void OnEditorSyntaxHighlightingApplied(object? sender, ElementTheme theme)
    {
        ApplyEditorTheme(_theme);
    }

    private void OnEditorActualThemeChanged(FrameworkElement sender, object args)
    {
        ApplyEditorTheme(_theme);
    }

    private void OnEditorModifiedEvent(WinUIEditor.Editor sender, ModifiedEventArgs args)
    {
        OnEditorModified();
    }

    private void OnEditorUpdateUI(WinUIEditor.Editor sender, UpdateUIEventArgs args)
    {
        UpdateCaretStatus();
    }

    private void OnEditorModified()
    {
        if (_closed || !_editorIsSource || _suppressEditorModified)
        {
            return;
        }

        _sourceText = Editor.Editor.GetText(Editor.Editor.Length);
        DirtyChanged?.Invoke(this, EventArgs.Empty);
        TextEdited?.Invoke(this, EventArgs.Empty);
        UpdateStats();
        _renderTimer.Stop();
        _renderTimer.Start();
    }

    private void Render()
    {
        if (_closed)
        {
            return;
        }

        _renderTimer.Stop();
        PublishSource();
    }

    private void PublishSource()
    {
        if (_direct2D)
        {
            PreviewD2D.AutoScrollToEnd = _autoScroll;
            PreviewD2D.Text = _sourceText;
        }
        else
        {
            Preview.Text = _sourceText;
        }

        UpdateStats();
    }

    private void ApplyEditorTheme(ElementTheme theme)
    {
        _theme = theme;
        if (_closed || !_editorInitialized || !_highlighterAttached)
        {
            return;
        }

        ScintilluaMarkdownHighlighter.ApplyTheme(Editor.Editor, theme, Editor.ActualTheme);
    }

    private void ApplyEditorFontSize()
    {
        // WinUIEdit renders Scintilla's default 11pt styles; FontSize on the XAML
        // control does not reach the text. Zoom the Scintilla view around the sample's
        // 13pt baseline so the default keeps the original look.
        Editor.Editor.Zoom = (int)Math.Round(_fontSize - 13);
    }

    private void ApplyEditorWrap()
    {
        Editor.Editor.WrapMode = _wordWrap ? Wrap.Word : Wrap.None;
        ScrollViewer.SetHorizontalScrollBarVisibility(
            Editor,
            _wordWrap ? ScrollBarVisibility.Disabled : ScrollBarVisibility.Auto);
    }

    private void UpdateActionState()
    {
        var canUseSelection = _direct2D && _textSelectionEnabled;
        SelectAllMenuItem.IsEnabled = canUseSelection;
        CopyMenuItem.IsEnabled = canUseSelection;
        ClearSelectionMenuItem.IsEnabled = canUseSelection;
        ScrollEndMenuItem.IsEnabled = _direct2D;
    }

    private void OnSelectAll(object sender, RoutedEventArgs e)
    {
        if (!_direct2D || !_textSelectionEnabled)
        {
            return;
        }

        PreviewD2D.SelectAll();
        StatusMessage?.Invoke(this, "Selected the entire document");
    }

    private void OnCopySelection(object sender, RoutedEventArgs e)
    {
        if (!_direct2D || !_textSelectionEnabled)
        {
            return;
        }

        if (PreviewD2D.CanCopy)
        {
            PreviewD2D.Copy();
            StatusMessage?.Invoke(this, "Copied the selection to the clipboard");
        }
        else
        {
            StatusMessage?.Invoke(this, "Nothing is selected");
        }
    }

    private void OnClearSelection(object sender, RoutedEventArgs e)
    {
        if (!_direct2D)
        {
            return;
        }

        PreviewD2D.ClearSelection();
        StatusMessage?.Invoke(this, "Selection cleared");
    }

    private void OnScrollToEnd(object sender, RoutedEventArgs e)
    {
        if (!_direct2D)
        {
            return;
        }

        PreviewD2D.ScrollToEnd();
        StatusMessage?.Invoke(this, "Scrolled to the end");
    }

    private void UpdateStats()
    {
        var characters = _sourceText.Length;
        var lines = 0;
        for (var index = 0; index < _sourceText.Length; index++)
        {
            var character = _sourceText[index];
            if (character == '\n')
            {
                lines++;
            }
            else if (character == '\r')
            {
                lines++;
                if (index + 1 < _sourceText.Length && _sourceText[index + 1] == '\n')
                {
                    index++;
                }
            }
        }

        if (characters > 0)
        {
            lines++;
        }

        _statsSummary = $"{characters:N0} chars · {lines:N0} lines";
        StatsChanged?.Invoke(this, EventArgs.Empty);
    }

    private void UpdateCaretStatus()
    {
        if (_closed || !_editorInitialized)
        {
            return;
        }

        var position = Editor.Editor.SelectionStart;
        var line = Editor.Editor.LineFromPosition(position);
        var lineStart = Editor.Editor.PositionFromLine(line);
        var column = Editor.Editor.CountCodeUnits(lineStart, position);
        _caretText = $"Ln {line + 1}, Col {column + 1}";
        StatsChanged?.Invoke(this, EventArgs.Empty);
    }
}