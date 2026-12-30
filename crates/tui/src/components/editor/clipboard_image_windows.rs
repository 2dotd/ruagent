//! Port of `docker-agent/pkg/tui/components/editor/clipboard_image_windows.go`.

use super::super::paste::non_empty_trimmed_lines;
use super::read_clipboard_command;

fn windows_clipboard(script: &str) -> Result<Vec<u8>, String> {
    const SETUP: &str = "
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
Add-Type -AssemblyName System.Windows.Forms
";
    let command = format!("{SETUP}{script}");
    read_clipboard_command(
        "powershell.exe",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-STA",
            "-Command",
            &command,
        ],
    )
}

pub(crate) fn read_system_clipboard_image() -> Result<Vec<u8>, String> {
    windows_clipboard(
        "
Add-Type -AssemblyName System.Drawing
$img = [System.Windows.Forms.Clipboard]::GetImage()
if ($null -ne $img) {
	$ms = New-Object System.IO.MemoryStream
	try {
		$img.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
		$ms.WriteTo([Console]::OpenStandardOutput())
	} finally {
		$ms.Dispose()
		$img.Dispose()
	}
}",
    )
}

pub(crate) fn read_system_clipboard_files() -> Result<Vec<String>, String> {
    let data = windows_clipboard("[System.Windows.Forms.Clipboard]::GetFileDropList()")?;
    Ok(non_empty_trimmed_lines(&String::from_utf8_lossy(&data))
        .into_iter()
        .map(str::to_string)
        .collect())
}

pub(crate) fn read_system_clipboard_text() -> Result<String, String> {
    let data = windows_clipboard("[Console]::Write([System.Windows.Forms.Clipboard]::GetText())")?;
    String::from_utf8(data).map_err(|e| e.to_string())
}
