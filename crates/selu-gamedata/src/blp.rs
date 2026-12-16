pub fn decode(bytes: &[u8]) -> Result<image::RgbaImage, String> {
    match bytes.get(..4) {
        Some(b"BLP1") => decode_blp1(bytes),
        Some(b"BLP2") => decode_blp2(bytes),
        Some(_) => Err("unsupported BLP version".into()),
        None => Err("truncated BLP header".into()),
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let b = bytes.get(offset..offset + 4).ok_or("truncated BLP")?;
    Ok(u32::from_le_bytes(b.try_into().unwrap()))
}

fn decode_paletted(
    palette: &[u8],
    data: &[u8],
    w: usize,
    h: usize,
    alpha_depth: u8,
    palette_inverted_alpha: bool,
) -> Result<image::RgbaImage, String> {
    let n = w * h;
    let indexes = data.get(..n).ok_or("truncated BLP indexes")?;
    let alpha_data = &data[n..];
    let mut rgba = Vec::with_capacity(n * 4);
    for (i, index) in indexes.iter().enumerate() {
        let c = &palette[*index as usize * 4..][..4];
        let a = if palette_inverted_alpha {
            if alpha_depth == 0 {
                255
            } else {
                255u8.saturating_sub(c[3])
            }
        } else {
            match alpha_depth {
                0 => 255,
                1 => {
                    if alpha_data.get(i / 8).ok_or("truncated BLP alpha")? & (1 << (i % 8)) != 0 {
                        255
                    } else {
                        0
                    }
                }
                4 => {
                    ((alpha_data.get(i / 2).ok_or("truncated BLP alpha")? >> ((i % 2) * 4)) & 15)
                        * 17
                }
                8 => *alpha_data.get(i).ok_or("truncated BLP alpha")?,
                _ => return Err("unsupported BLP alpha depth".into()),
            }
        };
        rgba.extend_from_slice(&[c[2], c[1], c[0], a]);
    }
    image::RgbaImage::from_raw(w as u32, h as u32, rgba)
        .ok_or_else(|| "invalid image length".into())
}

fn decode_blp1(bytes: &[u8]) -> Result<image::RgbaImage, String> {
    if bytes.len() < 156 {
        return Err("truncated BLP header".into());
    }
    let compression = read_u32(bytes, 4)?;
    let flags = read_u32(bytes, 8)?;
    let (w, h) = (read_u32(bytes, 12)? as usize, read_u32(bytes, 16)? as usize);
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return Err("invalid BLP dimensions".into());
    }
    let picture_type = read_u32(bytes, 20)?;
    let start = read_u32(bytes, 28)? as usize;
    let len = read_u32(bytes, 92)? as usize;
    let data = bytes
        .get(start..start.checked_add(len).ok_or("invalid BLP offset")?)
        .ok_or("truncated BLP mip")?;
    match compression {
        0 => {
            let header_size = read_u32(bytes, 156)? as usize;
            let header_end = 160usize
                .checked_add(header_size)
                .ok_or("invalid BLP JPEG header size")?;
            let header = bytes
                .get(160..header_end)
                .ok_or("truncated BLP JPEG header")?;
            let mut jpeg = Vec::with_capacity(header.len() + data.len());
            jpeg.extend_from_slice(header);
            jpeg.extend_from_slice(data);
            let mut rgba = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg)
                .map_err(|e| format!("invalid BLP1 JPEG: {e}"))?
                .to_rgba8();
            if rgba.width() as usize != w || rgba.height() as usize != h {
                return Err("BLP1 JPEG dimensions mismatch header".into());
            }
            // BLP1 JPEG stores components in BGRA order (Intel JPEG Library).
            for px in rgba.pixels_mut() {
                px.0.swap(0, 2);
                if flags == 0 {
                    px.0[3] = 255;
                }
            }
            Ok(rgba)
        }
        1 => {
            let palette = bytes.get(156..1180).ok_or("truncated BLP palette")?;
            let alpha_depth = u8::try_from(flags).map_err(|_| "unsupported BLP alpha depth")?;
            let palette_inverted_alpha = picture_type == 5;
            decode_paletted(palette, data, w, h, alpha_depth, palette_inverted_alpha)
        }
        _ => Err("unsupported BLP1 compression".into()),
    }
}

fn rgb565(c: u16) -> [u8; 3] {
    let r = ((c >> 11) & 31) as u8;
    let g = ((c >> 5) & 63) as u8;
    let b = (c & 31) as u8;
    [
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
    ]
}

/// Native BC1/DXT1 decoder honouring BLP2's `alpha_depth` (`alpha > 0` enables
/// 1-bit punch-through transparency when `c0 <= c1` and index == 3).
fn decode_dxt1(
    data: &[u8],
    w: usize,
    h: usize,
    has_alpha: bool,
) -> Result<image::RgbaImage, String> {
    let bw = w.div_ceil(4);
    let bh = h.div_ceil(4);
    let needed = bw
        .checked_mul(bh)
        .and_then(|n| n.checked_mul(8))
        .ok_or("invalid BLP dimensions")?;
    let blocks = data.get(..needed).ok_or("truncated BLP DXT1 mip")?;
    let mut rgba = vec![0u8; w * h * 4];
    for by in 0..bh {
        for bx in 0..bw {
            let block = &blocks[(by * bw + bx) * 8..][..8];
            let c0 = u16::from_le_bytes([block[0], block[1]]);
            let c1 = u16::from_le_bytes([block[2], block[3]]);
            let bits = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
            let [r0, g0, b0] = rgb565(c0);
            let [r1, g1, b1] = rgb565(c1);
            let palette = if c0 > c1 || !has_alpha {
                [
                    [r0, g0, b0, 255],
                    [r1, g1, b1, 255],
                    [
                        ((2 * u16::from(r0) + u16::from(r1) + 1) / 3) as u8,
                        ((2 * u16::from(g0) + u16::from(g1) + 1) / 3) as u8,
                        ((2 * u16::from(b0) + u16::from(b1) + 1) / 3) as u8,
                        255,
                    ],
                    [
                        ((u16::from(r0) + 2 * u16::from(r1) + 1) / 3) as u8,
                        ((u16::from(g0) + 2 * u16::from(g1) + 1) / 3) as u8,
                        ((u16::from(b0) + 2 * u16::from(b1) + 1) / 3) as u8,
                        255,
                    ],
                ]
            } else {
                [
                    [r0, g0, b0, 255],
                    [r1, g1, b1, 255],
                    [
                        ((u16::from(r0) + u16::from(r1)) / 2) as u8,
                        ((u16::from(g0) + u16::from(g1)) / 2) as u8,
                        ((u16::from(b0) + u16::from(b1)) / 2) as u8,
                        255,
                    ],
                    [0, 0, 0, 0],
                ]
            };
            for py in 0..4 {
                let y = by * 4 + py;
                if y >= h {
                    break;
                }
                for px in 0..4 {
                    let x = bx * 4 + px;
                    if x >= w {
                        break;
                    }
                    let idx = ((bits >> (2 * (py * 4 + px))) & 3) as usize;
                    let dst = (y * w + x) * 4;
                    rgba[dst..dst + 4].copy_from_slice(&palette[idx]);
                }
            }
        }
    }
    image::RgbaImage::from_raw(w as u32, h as u32, rgba)
        .ok_or_else(|| "invalid image length".into())
}

fn decode_blp2(bytes: &[u8]) -> Result<image::RgbaImage, String> {
    if bytes.len() < 148 {
        return Err("truncated BLP header".into());
    }
    let encoding = *bytes.get(8).ok_or("truncated BLP")?;
    let alpha = bytes[9];
    let (w, h) = (read_u32(bytes, 12)? as usize, read_u32(bytes, 16)? as usize);
    if w == 0 || h == 0 || w > 4096 || h > 4096 {
        return Err("invalid BLP dimensions".into());
    }
    let start = read_u32(bytes, 20)? as usize;
    let len = read_u32(bytes, 84)? as usize;
    let data = bytes
        .get(start..start.checked_add(len).ok_or("invalid BLP offset")?)
        .ok_or("truncated BLP mip")?;
    let n = w * h;
    match encoding {
        1 => {
            let palette = bytes.get(148..1172).ok_or("truncated BLP palette")?;
            decode_paletted(palette, data, w, h, alpha, false)
        }
        3 => {
            let mut rgba = Vec::with_capacity(n * 4);
            for c in data
                .get(..n * 4)
                .ok_or("truncated BLP pixels")?
                .as_chunks::<4>()
                .0
                .iter()
            {
                rgba.extend_from_slice(&[c[2], c[1], c[0], c[3]]);
            }
            image::RgbaImage::from_raw(w as u32, h as u32, rgba)
                .ok_or_else(|| "invalid image length".into())
        }
        2 => {
            if bytes[10] == 0 {
                return decode_dxt1(data, w, h, alpha > 0);
            }
            // BLP2 stores the same DXT3/DXT5 blocks as DDS, without the DDS header.
            let fourcc = match bytes[10] {
                1 => b"DXT3",
                7 => b"DXT5",
                _ => return Err("unsupported BLP alpha encoding".into()),
            };
            let mut dds = vec![0u8; 128];
            dds[..4].copy_from_slice(b"DDS ");
            for (offset, value) in [
                (4, 124u32),
                (8, 0x81007),
                (12, h as u32),
                (16, w as u32),
                (20, len as u32),
                (76, 32),
                (80, 4),
                (108, 0x1000),
            ] {
                dds[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            }
            dds[84..88].copy_from_slice(fourcc);
            dds.extend_from_slice(data);
            let image = image::load_from_memory_with_format(&dds, image::ImageFormat::Dds)
                .map_err(|e| e.to_string())?
                .to_rgba8();
            Ok(image)
        }
        _ => Err("unsupported BLP encoding".into()),
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn bgra_and_truncation() {
        let mut b = vec![0; 152];
        b[..4].copy_from_slice(b"BLP2");
        b[8] = 3;
        for (p, v) in [(12, 1u32), (16, 1), (20, 148), (84, 4)] {
            b[p..p + 4].copy_from_slice(&v.to_le_bytes());
        }
        b[148..].copy_from_slice(&[10, 20, 30, 255]);
        assert_eq!(super::decode(&b).unwrap().as_raw(), &[30, 20, 10, 255]);
        for n in 0..b.len() {
            assert!(super::decode(&b[..n]).is_err());
        }
    }

    #[test]
    fn blp2_dxt1_honours_one_bit_punch_through_alpha() {
        let mut b = vec![0u8; 148 + 8];
        b[..4].copy_from_slice(b"BLP2");
        b[8] = 2; // DXT
        b[9] = 1; // 1-bit alpha
        b[10] = 0; // DXT1
        for (p, v) in [(12, 4u32), (16, 4), (20, 148), (84, 8)] {
            b[p..p + 4].copy_from_slice(&v.to_le_bytes());
        }
        // c0 = 0x0000 <= c1 = 0xffff, pixel 0 uses index 3 (transparent), pixel 1 uses index 1 (white).
        b[148..150].copy_from_slice(&0x0000u16.to_le_bytes());
        b[150..152].copy_from_slice(&0xffffu16.to_le_bytes());
        b[152..156].copy_from_slice(&(0b01_11u32).to_le_bytes());
        let img = super::decode(&b).unwrap();
        assert_eq!(img.get_pixel(0, 0).0, [0, 0, 0, 0]);
        assert_eq!(img.get_pixel(1, 0).0, [255, 255, 255, 255]);

        // With alpha_depth = 0, index 3 stays opaque instead of punching through.
        b[9] = 0;
        let opaque = super::decode(&b).unwrap();
        assert_eq!(opaque.get_pixel(0, 0).0[3], 255);
    }

    #[test]
    fn blp1_paletted_explicit_and_palette_alpha_and_truncation() {
        // 2x1 paletted BLP1 with 8-bit explicit alpha (picture_type = 4).
        let mip_offset = 1180u32;
        let mut b = vec![0u8; 1180 + 4];
        b[..4].copy_from_slice(b"BLP1");
        for (p, v) in [
            (4, 1u32),
            (8, 8),
            (12, 2),
            (16, 1),
            (20, 4),
            (28, mip_offset),
            (92, 4),
        ] {
            b[p..p + 4].copy_from_slice(&v.to_le_bytes());
        }
        // Palette entry 0: BGRA = (30, 20, 10, 0); entry 1: BGRA = (60, 50, 40, 200).
        b[156..160].copy_from_slice(&[30, 20, 10, 0]);
        b[160..164].copy_from_slice(&[60, 50, 40, 200]);
        // Pixel indices [0, 1], alpha bytes [128, 255].
        b[1180..1184].copy_from_slice(&[0, 1, 128, 255]);
        let img = super::decode(&b).unwrap();
        assert_eq!(img.dimensions(), (2, 1));
        assert_eq!(img.as_raw(), &[10, 20, 30, 128, 40, 50, 60, 255]);

        // picture_type = 5 uses inverted palette alpha (255 - palette[idx].a).
        b[20..24].copy_from_slice(&5u32.to_le_bytes());
        let img = super::decode(&b).unwrap();
        assert_eq!(img.as_raw(), &[10, 20, 30, 255, 40, 50, 60, 55]);

        // 1-bit alpha on 2x1: bit0=1, bit1=0 -> [255, 0].
        b[20..24].copy_from_slice(&4u32.to_le_bytes());
        b[8..12].copy_from_slice(&1u32.to_le_bytes());
        b[92..96].copy_from_slice(&3u32.to_le_bytes());
        b[1182] = 0b01;
        let img = super::decode(&b[..1183]).unwrap();
        assert_eq!(img.as_raw(), &[10, 20, 30, 255, 40, 50, 60, 0]);

        // Truncated header / mip fails cleanly.
        assert!(super::decode(&b[..155]).is_err());
        assert!(super::decode(&b[..1181]).is_err());
    }

    #[test]
    fn blp1_jpeg_joins_shared_header_and_swaps_bgr_to_rgb() {
        // Encode a tiny 8x8 solid-blue RGB JPEG so after BLP1 BGR->RGB swap it becomes red.
        let mut src = image::RgbImage::new(8, 8);
        for p in src.pixels_mut() {
            *p = image::Rgb([10, 40, 220]);
        }
        let mut encoded = Vec::new();
        {
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 100);
            enc.encode_image(&src).unwrap();
        }
        // Split at an arbitrary boundary to exercise shared header + mip0 concatenation.
        let split = encoded.len() / 2;
        let (hdr, body) = encoded.split_at(split);
        let mip_offset = (160 + hdr.len()) as u32;
        let mut blp = vec![0u8; 160 + hdr.len() + body.len()];
        blp[..4].copy_from_slice(b"BLP1");
        for (p, v) in [
            (4, 0u32),
            (8, 0),
            (12, 8),
            (16, 8),
            (20, 4),
            (28, mip_offset),
            (92, body.len() as u32),
            (156, hdr.len() as u32),
        ] {
            blp[p..p + 4].copy_from_slice(&v.to_le_bytes());
        }
        blp[160..160 + hdr.len()].copy_from_slice(hdr);
        blp[160 + hdr.len()..].copy_from_slice(body);
        let img = super::decode(&blp).unwrap();
        assert_eq!(img.dimensions(), (8, 8));
        let [r, g, b, a] = img.get_pixel(0, 0).0;
        assert!(
            r > 200 && g < 60 && b < 30 && a == 255,
            "got {:?}",
            [r, g, b, a]
        );
    }
}
