//! What a file is, judged by its extension: one of six content kinds, each with its own colour, plus the words shown in the
//! Type column.

use super::words;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default, Hash)]
pub enum Kind {
    Text,
    Code,
    Program,
    Picture,
    Media,
    #[default]
    Other,
}
pub const KINDS: usize = 6;
impl Kind {
    pub const ALL: [Kind; KINDS] = [Kind::Text, Kind::Code, Kind::Program, Kind::Picture, Kind::Media, Kind::Other];
    /// "Text", "Sound and video"
    pub fn name(self) -> &'static str {
        words::of(["Text", "Code", "Programs", "Pictures", "Sound and video", "Other"][self as usize])
    }
}

/// Bytes per kind.
pub type KindTotals = [u64; KINDS];

use Kind::*;
/// Sorted by extension.
#[rustfmt::skip]
const KNOWN: [(&str, Kind, &str); 170] = [
    ("7z", Other, "7-Zip archive"), ("a", Program, "Static library"), ("aac", Media, "AAC audio"),
    ("ai", Picture, "Illustrator drawing"), ("aiff", Media, "AIFF audio"), ("apk", Program, "Android app"),
    ("arw", Picture, "Camera raw picture"), ("asm", Code, "Assembly source"), ("avi", Media, "AVI video"),
    ("avif", Picture, "AVIF picture"), ("bak", Other, "Backup"), ("bat", Code, "Batch file"),
    ("bin", Other, "Binary data"), ("blend", Other, "Blender scene"), ("bmp", Picture, "Bitmap picture"),
    ("c", Code, "C source"), ("cc", Code, "C++ source"), ("cfg", Code, "Settings"), ("class", Program, "Java class"),
    ("cmake", Code, "CMake script"), ("cmd", Code, "Batch file"), ("com", Program, "Application"),
    ("conf", Code, "Settings"), ("cpp", Code, "C++ source"), ("cr2", Picture, "Camera raw picture"),
    ("cs", Code, "C# source"), ("csproj", Code, "VS project"), ("css", Code, "Style sheet"), ("csv", Text, "CSV table"),
    ("cxx", Code, "C++ source"), ("dat", Other, "Data"), ("db", Other, "Database"), ("dds", Picture, "Texture"),
    ("dll", Program, "Library"), ("dmg", Other, "Disk image"), ("dng", Picture, "Camera raw picture"),
    ("doc", Text, "Word document"), ("docx", Text, "Word document"), ("eml", Text, "Mail message"),
    ("epub", Text, "E-book"), ("exe", Program, "Application"), ("exr", Picture, "HDR picture"),
    ("fbx", Other, "3D model"), ("flac", Media, "FLAC audio"), ("flv", Media, "Flash video"), ("frag", Code, "Shader"),
    ("furl", Other, "Furl archive"), ("gif", Picture, "GIF picture"), ("gitignore", Code, "Git settings"),
    ("glb", Other, "3D model"), ("glsl", Code, "Shader"), ("go", Code, "Go source"), ("gradle", Code, "Gradle script"),
    ("gz", Other, "GZip archive"), ("h", Code, "C header"), ("hdr", Picture, "HDR picture"),
    ("heic", Picture, "HEIC picture"), ("hlsl", Code, "Shader"), ("hpp", Code, "C++ header"), ("htm", Code, "Web page"),
    ("html", Code, "Web page"), ("hxx", Code, "C++ header"), ("ico", Picture, "Icon"), ("img", Other, "Disk image"),
    ("ini", Code, "Settings"), ("inl", Code, "C++ header"), ("ipynb", Code, "Notebook"), ("iso", Other, "Disc image"),
    ("jar", Program, "Java archive"), ("java", Code, "Java source"), ("jpeg", Picture, "JPEG picture"),
    ("jpg", Picture, "JPEG picture"), ("js", Code, "JavaScript"), ("json", Code, "JSON"), ("jsx", Code, "JavaScript"),
    ("kra", Picture, "Krita picture"), ("kt", Code, "Kotlin source"), ("lib", Program, "Static library"),
    ("lnk", Other, "Shortcut"), ("log", Text, "Log"), ("lua", Code, "Lua script"), ("m4a", Media, "AAC audio"),
    ("m4v", Media, "MP4 video"), ("md", Text, "Markdown"), ("mid", Media, "MIDI music"), ("mjs", Code, "JavaScript"),
    ("mkv", Media, "Matroska video"), ("mov", Media, "QuickTime video"), ("mp3", Media, "MP3 audio"),
    ("mp4", Media, "MP4 video"), ("mpeg", Media, "MPEG video"), ("mpg", Media, "MPEG video"),
    ("msi", Program, "Installer"), ("msix", Program, "Installer"), ("nef", Picture, "Camera raw picture"),
    ("o", Program, "Object file"), ("obj", Program, "Object file"), ("ocx", Program, "Library"),
    ("ods", Text, "OpenDocument sheet"), ("odt", Text, "OpenDocument text"), ("ogg", Media, "Ogg audio"),
    ("opus", Media, "Opus audio"), ("otf", Other, "Font"), ("pdb", Program, "Debug symbols"),
    ("pdf", Text, "PDF document"), ("php", Code, "PHP script"), ("png", Picture, "PNG picture"),
    ("po", Text, "Translation"), ("ppt", Text, "PowerPoint slides"), ("pptx", Text, "PowerPoint slides"),
    ("ps1", Code, "PowerShell script"), ("psd", Picture, "Photoshop picture"), ("py", Code, "Python script"),
    ("pyc", Program, "Python bytecode"), ("pyd", Program, "Python module"), ("qcow", Other, "Disk image"),
    ("qcow2", Other, "Disk image"), ("rar", Other, "RAR archive"), ("rb", Code, "Ruby script"),
    ("rc", Code, "Resource script"), ("rs", Code, "Rust source"), ("rtf", Text, "Rich text"),
    ("scr", Program, "Screen saver"), ("scss", Code, "Style sheet"), ("sh", Code, "Shell script"),
    ("sln", Code, "VS solution"), ("so", Program, "Library"), ("sql", Code, "SQL script"),
    ("sqlite", Other, "Database"), ("srt", Text, "Subtitles"), ("svg", Picture, "SVG drawing"),
    ("swift", Code, "Swift source"), ("sys", Program, "Driver"), ("tar", Other, "Tar archive"), ("tex", Text, "LaTeX"),
    ("tga", Picture, "Targa picture"), ("tif", Picture, "TIFF picture"), ("tiff", Picture, "TIFF picture"),
    ("tmp", Other, "Temporary file"), ("toml", Code, "TOML"), ("ts", Code, "TypeScript"), ("tsv", Text, "TSV table"),
    ("tsx", Code, "TypeScript"), ("ttf", Other, "Font"), ("txt", Text, "Text document"),
    ("url", Text, "Internet shortcut"), ("vcxproj", Code, "VS project"), ("vdi", Other, "Disk image"),
    ("vert", Code, "Shader"), ("vhd", Other, "Disk image"), ("vhdx", Other, "Disk image"),
    ("vmdk", Other, "Disk image"), ("vue", Code, "Vue component"), ("wasm", Program, "WebAssembly"),
    ("wav", Media, "Wave audio"), ("webm", Media, "WebM video"), ("webp", Picture, "WebP picture"),
    ("wma", Media, "Windows Media audio"), ("wmv", Media, "Windows Media video"), ("woff", Other, "Web font"),
    ("woff2", Other, "Web font"), ("xaml", Code, "XAML"), ("xcf", Picture, "GIMP picture"),
    ("xls", Text, "Excel workbook"), ("xlsx", Text, "Excel workbook"), ("xml", Code, "XML"), ("yaml", Code, "YAML"),
    ("yml", Code, "YAML"), ("zip", Other, "ZIP archive"), ("zst", Other, "Zstandard archive"),
];

/// Extension without the dot, empty when there is none or it is too long to be one.
fn extension_of(name: &str) -> &str {
    let Some(dot) = name.rfind(['.', '/', '\\']) else { return "" };
    let extension = if name.as_bytes()[dot] == b'.' { &name[dot + 1..] } else { "" };
    if extension.encode_utf16().count() <= 12 { extension } else { "" }
}
fn look_up(extension: &str) -> Option<&'static (&'static str, Kind, &'static str)> {
    let lower = extension.to_ascii_lowercase();
    KNOWN.binary_search_by(|k| k.0.cmp(&lower)).ok().map(|i| &KNOWN[i])
}

pub fn kind_of(file_name: &str) -> Kind {
    look_up(extension_of(file_name)).map_or(Kind::Other, |k| k.1)
}
/// "C++ source", "XYZ file"
pub fn type_name(file_name: &str) -> String {
    let extension = extension_of(file_name);
    match look_up(extension) {
        _ if extension.is_empty() => t!("File").into(),
        Some(known) => words::of(known.2).into(),
        None => t!("{} file", extension.to_ascii_uppercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files() {
        assert!(KNOWN.is_sorted_by_key(|k| k.0));
        for (name, kind, of) in [
            ("a.TXT", Kind::Text, "Text document"),
            ("x/y.cpp", Kind::Code, "C++ source"),
            ("b.tar.gz", Kind::Other, "GZip archive"),
            (".gitignore", Kind::Code, "Git settings"),
            ("README", Kind::Other, "File"),
            ("a.b/c", Kind::Other, "File"),
            ("a.xyz", Kind::Other, "XYZ file"),
            ("a.", Kind::Other, "File"),
            ("a.averyverylongone", Kind::Other, "File"),
            ("ü.ürg", Kind::Other, "üRG file"),
        ] {
            assert_eq!((kind_of(name), type_name(name).as_str()), (kind, of), "{name}");
        }
        assert_eq!(Kind::Media.name(), "Sound and video");
    }
}
