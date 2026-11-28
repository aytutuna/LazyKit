//! Small PDF files laid out byte by byte.

pub struct File {
    pub out: Vec<u8>,
    offsets: Vec<(u32, usize)>,
}

impl File {
    pub fn new(version: &str) -> File {
        File {
            out: format!("%PDF-{version}\n").into_bytes(),
            offsets: Vec::new(),
        }
    }

    pub fn obj(&mut self, number: u32, body: &str) -> &mut File {
        self.offsets.push((number, self.out.len()));
        self.out
            .extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
        self
    }

    /// A stream whose bytes are given as stored.
    pub fn stream(&mut self, number: u32, entries: &str, data: &[u8]) -> &mut File {
        self.offsets.push((number, self.out.len()));
        self.out.extend_from_slice(
            format!(
                "{number} 0 obj\n<<{entries} /Length {}>>\nstream\n",
                data.len()
            )
            .as_bytes(),
        );
        self.out.extend_from_slice(data);
        self.out.extend_from_slice(b"\nendstream\nendobj\n");
        self
    }

    /// With a table and a trailer.
    pub fn finish(&mut self, trailer: &str) -> Vec<u8> {
        let size = self.offsets.iter().map(|(n, _)| *n).max().unwrap_or(0) + 1;
        let start = self.out.len();
        let mut table = format!("xref\n0 {size}\n0000000000 65535 f \n");
        for n in 1..size {
            match self.offsets.iter().find(|(number, _)| *number == n) {
                Some((_, at)) => table.push_str(&format!("{at:010} 00000 n \n")),
                None => table.push_str("0000000000 00000 f \n"),
            }
        }
        table.push_str(&format!(
            "trailer\n<</Size {size} {trailer}>>\nstartxref\n{start}\n%%EOF\n"
        ));
        let mut file = self.out.clone();
        file.extend_from_slice(table.as_bytes());
        file
    }

    /// With a trailer and no table, so a reader has to scan.
    pub fn finish_without_table(&mut self, trailer: &str) -> Vec<u8> {
        let mut file = self.out.clone();
        file.extend_from_slice(format!("trailer\n<<{trailer}>>\n%%EOF\n").as_bytes());
        file
    }
}

pub fn hex(bytes: &[u8]) -> String {
    format!(
        "<{}>",
        bytes.iter().map(|b| format!("{b:02X}")).collect::<String>()
    )
}

pub fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}
