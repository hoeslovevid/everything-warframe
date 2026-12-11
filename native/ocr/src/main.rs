use everything_warframe_ocr::{prepare, Crop, Filter, MAX_PIXELS};
use std::io::{self, BufReader, BufWriter, Read, Write};

// Request: EWO1, dimensions and target width (u32 LE), filter, pixel order,
// tolerance, two RGB triples, then width * height * 4 image bytes.
// Response: u32 LE length followed by a PGM. Zero length signals invalid input.
const HEADER_SIZE: usize = 25;

fn run(input: impl Read, output: impl Write) -> io::Result<()> {
    let mut input = BufReader::new(input);
    let mut output = BufWriter::new(output);
    let mut source = Vec::new();
    let mut header = [0u8; HEADER_SIZE];
    while input.read(&mut header[..1])? != 0 {
        input.read_exact(&mut header[1..])?;
        let number =
            |offset| u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap()) as usize;
        let width = number(4);
        let height = number(8);
        let size = width.checked_mul(height).filter(|size| *size <= MAX_PIXELS);
        let Some(size) = size.filter(|_| &header[..4] == b"EWO1") else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid OCR frame",
            ));
        };
        source.resize(size * 4, 0);
        input.read_exact(&mut source)?;
        let filter = match header[16] {
            0 => Filter::Contrast,
            1 => Filter::Riven,
            2 => Filter::RelicTheme {
                tolerance: header[18],
                colors: [
                    header[19..22].try_into().unwrap(),
                    header[22..25].try_into().unwrap(),
                ],
            },
            3 => Filter::RelicEquinox,
            4 => Filter::RelicStalker,
            5 => Filter::RelicHighContrast,
            6 => Filter::Adaptive,
            _ => {
                output.write_all(&0u32.to_le_bytes())?;
                output.flush()?;
                continue;
            }
        };
        let crop = Crop {
            pixels: &source,
            width,
            height,
            bgra: header[17] == 1,
        };
        let result = prepare(crop, filter, number(12)).unwrap_or_default();
        output.write_all(&(result.len() as u32).to_le_bytes())?;
        output.write_all(&result)?;
        output.flush()?;
    }
    Ok(())
}

fn main() -> io::Result<()> {
    run(io::stdin().lock(), io::stdout().lock())
}
