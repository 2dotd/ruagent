//! Port of `docker-agent/pkg/tui/components/editor/clipboard_image_darwin.go`.

use super::super::paste::non_empty_trimmed_lines;
use super::read_clipboard_command;

const DARWIN_READ_CLIPBOARD_IMAGE_SCRIPT: &str = r#"
ObjC.import("AppKit");
function run() {
	var pb = $.NSPasteboard.generalPasteboard;
	var out = $.NSFileHandle.fileHandleWithStandardOutput;
	var types = ["public.png", "public.jpeg", "org.webmproject.webp", "com.compuserve.gif"];
	for (var i = 0; i < types.length; i++) {
		var data = pb.dataForType(types[i]);
		if (data && !data.isNil()) {
			out.writeData(data);
			return;
		}
	}
	var tiff = pb.dataForType("public.tiff");
	if (tiff && !tiff.isNil()) {
		var rep = $.NSBitmapImageRep.imageRepWithData(tiff);
		if (rep && !rep.isNil()) {
			var png = rep.representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $({}));
			if (png && !png.isNil()) out.writeData(png);
		}
	}
}
"#;

const DARWIN_READ_CLIPBOARD_FILES_SCRIPT: &str = r#"
ObjC.import("AppKit");
function run() {
	var pb = $.NSPasteboard.generalPasteboard;
	if (!pb || pb.isNil()) return "";
	var items = pb.pasteboardItems;
	if (!items || items.isNil()) return "";
	var count = items.count;
	var paths = [];
	for (var i = 0; i < count; i++) {
		var item = items.objectAtIndex(i);
		if (!item || item.isNil()) continue;
		var str = item.stringForType("public.file-url");
		if (!str || str.isNil()) continue;
		var url = $.NSURL.URLWithString(str);
		if (!url || url.isNil()) continue;
		var fileUrl = url.filePathURL;
		if (!fileUrl || fileUrl.isNil()) fileUrl = url;
		var p = fileUrl.path;
		if (p && !p.isNil()) paths.push(ObjC.unwrap(p));
	}
	return paths.join("\n");
}
"#;

pub(crate) fn read_system_clipboard_image() -> Result<Vec<u8>, String> {
    read_clipboard_command(
        "osascript",
        &["-l", "JavaScript", "-e", DARWIN_READ_CLIPBOARD_IMAGE_SCRIPT],
    )
}

pub(crate) fn read_system_clipboard_files() -> Result<Vec<String>, String> {
    let out = read_clipboard_command(
        "osascript",
        &["-l", "JavaScript", "-e", DARWIN_READ_CLIPBOARD_FILES_SCRIPT],
    )?;
    Ok(non_empty_trimmed_lines(&String::from_utf8_lossy(&out))
        .into_iter()
        .map(str::to_string)
        .collect())
}

pub(crate) fn read_system_clipboard_text() -> Result<String, String> {
    let data = read_clipboard_command("pbpaste", &[])?;
    String::from_utf8(data).map_err(|e| e.to_string())
}
