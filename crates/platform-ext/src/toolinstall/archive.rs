//! Extraction bounds for release archives (port of `pkg/toolinstall/archive.go`).

/// Conservative bounds that defend against zip-bomb / tar-bomb attacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_archive_compressed: u64,
    pub max_archive_uncompressed: u64,
    pub max_file_uncompressed: u64,
    pub max_archive_entries: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_archive_compressed: 1 << 30,   // 1 GiB
            max_archive_uncompressed: 2 << 30, // 2 GiB
            max_file_uncompressed: 500 << 20,  // 500 MiB
            max_archive_entries: 100_000,
        }
    }
}

/// Variables available in aqua asset name templates (Go `templateData`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TemplateData {
    pub version: String,
    pub os: String,
    pub arch: String,
    pub format: String,
}

impl super::gotemplate::Data for TemplateData {
    fn field(&self, name: &str) -> Option<String> {
        match name {
            "Version" => Some(self.version.clone()),
            "OS" => Some(self.os.clone()),
            "Arch" => Some(self.arch.clone()),
            "Format" => Some(self.format.clone()),
            _ => None,
        }
    }
}

/// Renders an aqua asset template (Go `renderTemplate`).
pub fn render_template(tmpl: &str, data: &TemplateData) -> super::error::Result<String> {
    use super::error::Error;
    let parsed = super::gotemplate::Template::parse(tmpl)
        .map_err(|e| Error::msg(format!("parsing template {tmpl:?}: {e}")))?;
    parsed
        .execute(data)
        .map_err(|e| Error::msg(format!("executing template {tmpl:?}: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data() -> TemplateData {
        TemplateData {
            version: "v1.2.3".into(),
            os: "linux".into(),
            arch: "amd64".into(),
            format: "tar.gz".into(),
        }
    }

    #[test]
    fn renders_fields_and_trim_v() {
        let got = render_template(
            "tool_{{.Version | trimV}}_{{.OS}}_{{.Arch}}.{{.Format}}",
            &data(),
        )
        .unwrap();
        assert_eq!(got, "tool_1.2.3_linux_amd64.tar.gz");
    }

    #[test]
    fn unknown_field_errors() {
        let err = render_template("{{.Nope}}", &data()).unwrap_err();
        assert!(err.to_string().contains("executing template"), "{err}");
    }

    #[test]
    fn parse_error_is_reported() {
        let err = render_template("{{.Version", &data()).unwrap_err();
        assert!(err.to_string().contains("parsing template"), "{err}");
    }
}
