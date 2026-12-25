//! Minimal port of Go `text/tabwriter` (space padding, no flags): enough for
//! the repeat-diagnostics and baseline tables, which must align like Go.

pub(crate) struct TabWriter {
    minwidth: usize,
    padding: usize,
    buf: String,
}

impl TabWriter {
    /// Go `tabwriter.NewWriter(out, minwidth, tabwidth, padding, ' ', 0)`.
    pub(crate) fn new(minwidth: usize, padding: usize) -> Self {
        Self {
            minwidth,
            padding,
            buf: String::new(),
        }
    }

    pub(crate) fn write(&mut self, s: &str) {
        self.buf.push_str(s);
    }

    /// Go `Flush`: returns the aligned text.
    pub(crate) fn flush(mut self) -> String {
        let text = std::mem::take(&mut self.buf);
        let mut lines: Vec<Vec<&str>> = text.split('\n').map(|l| l.split('\t').collect()).collect();
        // The text after the final newline is an unterminated (usually empty) line.
        let tail = lines.pop().unwrap_or_default().concat();
        let mut out = String::new();
        // A line without tabs ends a column block (Go flushes there).
        let mut start = 0;
        for (i, line) in lines.iter().enumerate() {
            if line.len() == 1 {
                self.format(&mut out, &lines, start, i, &mut Vec::new());
                out.push_str(line[0]);
                out.push('\n');
                start = i + 1;
            }
        }
        self.format(&mut out, &lines, start, lines.len(), &mut Vec::new());
        out.push_str(&tail);
        out
    }

    /// Go `Writer.format`: column blocks are maximal runs of lines that have
    /// a tab-terminated cell in the current column.
    fn format(
        &self,
        out: &mut String,
        lines: &[Vec<&str>],
        mut line0: usize,
        line1: usize,
        widths: &mut Vec<usize>,
    ) {
        let column = widths.len();
        let mut this = line0;
        while this < line1 {
            if column + 1 >= lines[this].len() {
                this += 1;
                continue;
            }
            self.write_lines(out, &lines[line0..this], widths);
            line0 = this;
            let mut width = self.minwidth;
            while this < line1 && column + 1 < lines[this].len() {
                width = width.max(lines[this][column].chars().count() + self.padding);
                this += 1;
            }
            widths.push(width);
            self.format(out, lines, line0, this, widths);
            widths.pop();
            line0 = this;
        }
        self.write_lines(out, &lines[line0..line1], widths);
    }

    fn write_lines(&self, out: &mut String, lines: &[Vec<&str>], widths: &[usize]) {
        for line in lines {
            for (j, cell) in line.iter().enumerate() {
                out.push_str(cell);
                if j < widths.len() {
                    let pad = widths[j].saturating_sub(cell.chars().count());
                    out.push_str(&" ".repeat(pad));
                }
            }
            out.push('\n');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligns_like_go() {
        let mut tw = TabWriter::new(0, 2);
        tw.write("a\tbbb\t\n");
        tw.write("cccc\td\t\n");
        assert_eq!(tw.flush(), "a     bbb  \ncccc  d    \n");
    }

    #[test]
    fn untabbed_line_splits_blocks() {
        let mut tw = TabWriter::new(0, 1);
        tw.write("x\ty\t\nplain\nlonger\tz\t\n");
        assert_eq!(tw.flush(), "x y \nplain\nlonger z \n");
    }
}
