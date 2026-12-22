//! Turns handout sheets (SVG) into pictures: PNG files, or one PDF with a picture per A4 page.
//! Needs in Cargo.toml:  resvg = "0.45"   flate2 = "1"

use resvg::{tiny_skia, usvg};
use std::io::Write;

pub const PAGE_W: u32 = 1240;
pub const PAGE_H: u32 = 1754;

/// Draw every sheet on a white page. System fonts are used for the text.
pub fn render(svgs: &[String]) -> Result<Vec<tiny_skia::Pixmap>, String> {
    let mut opt = usvg::Options::default();
    opt.fontdb_mut().load_system_fonts();
    svgs.iter()
        .map(|svg| {
            let tree = usvg::Tree::from_str(svg, &opt).map_err(|e| format!("could not read a sheet: {e}"))?;
            let mut pix = tiny_skia::Pixmap::new(PAGE_W, PAGE_H).ok_or_else(|| "could not allocate a page image".to_string())?;
            pix.fill(tiny_skia::Color::WHITE);
            resvg::render(&tree, tiny_skia::Transform::identity(), &mut pix.as_mut());
            Ok(pix)
        })
        .collect()
}

pub fn png(p: &tiny_skia::Pixmap) -> Result<Vec<u8>, String> {
    p.encode_png().map_err(|e| e.to_string())
}

/// A minimal PDF: each sheet is a losslessly compressed full-page picture (A4).
/// The text in it is part of the picture, so it cannot be selected or searched.
pub fn pdf(pages: &[tiny_skia::Pixmap]) -> Result<Vec<u8>, String> {
    use flate2::{write::ZlibEncoder, Compression};
    let n = pages.len();
    let mut objs: Vec<Vec<u8>> = vec![vec![]; 2 + 3 * n];
    let kids: String = (0..n).map(|i| format!("{} 0 R ", 3 + 3 * i)).collect();
    objs[0] = b"<< /Type /Catalog /Pages 2 0 R >>".to_vec();
    objs[1] = format!("<< /Type /Pages /Kids [{kids}] /Count {n} >>").into_bytes();
    for (i, p) in pages.iter().enumerate() {
        let (page, content, img) = (3 + 3 * i, 4 + 3 * i, 5 + 3 * i);
        objs[page - 1] = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /XObject << /Im0 {img} 0 R >> >> /Contents {content} 0 R >>"
        )
        .into_bytes();
        let c = "q 595 0 0 842 0 0 cm /Im0 Do Q";
        objs[content - 1] = format!("<< /Length {} >>\nstream\n{c}\nendstream", c.len()).into_bytes();
        let mut rgb = Vec::with_capacity(p.data().len() / 4 * 3);
        for px in p.data().chunks_exact(4) {
            rgb.extend_from_slice(&px[..3]);
        }
        let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
        z.write_all(&rgb).map_err(|e| e.to_string())?;
        let data = z.finish().map_err(|e| e.to_string())?;
        let mut o = format!(
            "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>\nstream\n",
            p.width(), p.height(), data.len()
        )
        .into_bytes();
        o.extend(data);
        o.extend(b"\nendstream");
        objs[img - 1] = o;
    }
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offs = vec![];
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.extend(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend(o);
        out.extend(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in &offs {
        out.extend(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    Ok(out)
}
