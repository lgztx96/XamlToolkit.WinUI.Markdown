using Microsoft.UI;
using Microsoft.UI.Xaml;
using Windows.UI;

namespace MarkdownSample.DotNet.Helpers;

/// <summary>
/// Colours the system caption buttons, which do not follow an element theme changed at runtime.
/// </summary>
internal static class TitleBarHelper
{
    public static void ApplyTheme(Window window, ElementTheme theme)
    {
        var titleBar = window.AppWindow?.TitleBar;
        if (titleBar is null)
        {
            return;
        }

        var dark = theme == ElementTheme.Dark;
        var foreground = dark ? Colors.White : Colors.Black;
        titleBar.ButtonForegroundColor = foreground;
        titleBar.ButtonHoverForegroundColor = foreground;
        titleBar.ButtonHoverBackgroundColor = dark
            ? Color.FromArgb(24, 255, 255, 255)
            : Color.FromArgb(24, 0, 0, 0);
    }
}