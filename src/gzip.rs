use flate2::bufread::GzDecoder;
use std::io::{self, BufRead, BufReader, Chain, Read};

pub(crate) const DEFAULT_INPUT_BUFFER: usize = 8 * 1024;
const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];

pub(crate) fn open_maybe_gzip<'a, R: Read + Send + 'a>(
    source: R,
    capacity: usize,
) -> io::Result<Box<dyn BufRead + Send + 'a>> {
    let mut buffered = BufReader::with_capacity(capacity, source);
    let first = buffered.fill_buf()?;
    if first == &GZIP_MAGIC[..1] {
        // A pipe can return the first magic byte before the second is available.
        buffered.consume(1);
        let is_gzip = buffered.fill_buf()?.first() == Some(&GZIP_MAGIC[1]);
        let prefix = &GZIP_MAGIC[..1];
        return Ok(if is_gzip {
            Box::new(BufReader::with_capacity(
                capacity,
                GzipMembers::new(buffered, prefix),
            ))
        } else {
            Box::new(prefix.chain(buffered))
        });
    }
    if first.starts_with(&GZIP_MAGIC) {
        return Ok(Box::new(BufReader::with_capacity(
            capacity,
            GzipMembers::new(buffered, &[]),
        )));
    }
    Ok(Box::new(buffered))
}

struct GzipMembers<R> {
    decoder: Option<GzDecoder<Chain<&'static [u8], R>>>,
}

impl<R: BufRead> GzipMembers<R> {
    fn new(source: R, prefix: &'static [u8]) -> Self {
        Self {
            decoder: Some(GzDecoder::new(prefix.chain(source))),
        }
    }
}

impl<R: BufRead> Read for GzipMembers<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while let Some(decoder) = &mut self.decoder {
            let n = decoder.read(out)?;
            if n != 0 {
                return Ok(n);
            }
            // After a complete member, gzread ignores bytes that do not
            // start another gzip member. Replay the first byte if the magic
            // spans two reads.
            let source = decoder.get_mut().get_mut().1;
            let bytes = source.fill_buf()?;
            let mut prefix = &[][..];
            let is_gzip = if bytes == &GZIP_MAGIC[..1] {
                source.consume(1);
                prefix = &GZIP_MAGIC[..1];
                source.fill_buf()?.first() == Some(&GZIP_MAGIC[1])
            } else {
                bytes.starts_with(&GZIP_MAGIC)
            };
            if !is_gzip {
                self.decoder = None;
                return Ok(0);
            }
            self.decoder = self.decoder.take().map(|decoder| {
                let (_, source) = decoder.into_inner().into_inner();
                GzDecoder::new(prefix.chain(source))
            });
        }
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{write::GzEncoder, Compression};
    use std::io::Write;

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut writer = GzEncoder::new(Vec::new(), Compression::fast());
        writer.write_all(bytes).unwrap();
        writer.finish().unwrap()
    }

    struct SplitMagic<'a>(&'a [u8], bool);

    impl Read for SplitMagic<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if std::mem::take(&mut self.1) && !buffer.is_empty() {
                self.0.read(&mut buffer[..1])
            } else {
                self.0.read(buffer)
            }
        }
    }

    #[test]
    fn reads_concatenated_members_with_a_split_magic_and_zero_padding() {
        let mut input = gzip(b">r\n");
        input.extend(gzip(b"ACGT\n"));
        input.resize(input.len() + 512, 0);
        let mut decoded = Vec::new();
        let source = SplitMagic(&input, true);
        open_maybe_gzip(source, 64)
            .unwrap()
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, b">r\nACGT\n");
    }

    #[test]
    fn passes_through_a_partial_magic_prefix_in_plain_input() {
        for input in [&b"\x1f"[..], &b"\x1fplain"[..]] {
            let mut decoded = Vec::new();
            open_maybe_gzip(SplitMagic(input, true), 64)
                .unwrap()
                .read_to_end(&mut decoded)
                .unwrap();
            assert_eq!(decoded, input);
        }
    }

    #[test]
    fn reports_an_invalid_member_checksum() {
        let mut input = gzip(b">r\nACGT\n");
        let checksum = input.len() - 8;
        input[checksum] ^= 1;
        input.resize(input.len() + 512, 0);
        assert!(open_maybe_gzip(&input[..], 64)
            .unwrap()
            .read_to_end(&mut Vec::new())
            .is_err());
    }

    #[test]
    fn ignores_trailing_bytes_after_a_complete_member() {
        for trailer in [&b"trailing text"[..], &b"\x1f"[..], &b"\x1f\0"[..]] {
            let mut input = gzip(b">r\nACGT\n");
            input.extend_from_slice(trailer);
            let mut decoded = Vec::new();
            open_maybe_gzip(&input[..], 1)
                .unwrap()
                .read_to_end(&mut decoded)
                .unwrap();
            assert_eq!(decoded, b">r\nACGT\n");
        }
    }

    #[test]
    fn checks_a_second_member_after_a_split_magic() {
        let mut input = gzip(b">r\n");
        input.extend(gzip(b"ACGT\n"));
        let mut decoded = Vec::new();
        open_maybe_gzip(&input[..], 1)
            .unwrap()
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, b">r\nACGT\n");
    }
}
