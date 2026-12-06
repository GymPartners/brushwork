//! brushwork CLI: photo -> painting PNG/JPG, plus debug maps.
//! Usage: brushwork IN.jpg -o OUT.jpg [--medium oil|watercolour] [--work 1200] [--out 2400] [--seed 1]
//!        [--size 1.0] [--detail 0.5] [--thickness 1.0] [--focus x,y,r]... [--debug DIR]
//!        [--mask subject.png] [--faces faces.txt]   (from tools/subject.mjs)

use brushwork::color::*;
use brushwork::grid::*;
use brushwork::*;
use std::time::Instant;

fn arg<T: std::str::FromStr>(args: &[String], name: &str, def: T) -> T {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok()).unwrap_or(def)
}

fn save(path: &str, w: usize, h: usize, rgba: Vec<u8>) {
    let img = image::RgbaImage::from_raw(w as u32, h as u32, rgba).expect("buffer");
    if path.ends_with(".jpg") || path.ends_with(".jpeg") {
        image::DynamicImage::ImageRgba8(img).to_rgb8().save_with_format(path, image::ImageFormat::Jpeg).expect("save jpg");
    } else {
        img.save(path).expect("save");
    }
}

fn lab_grid_to_bytes(g: &Grid3) -> Vec<u8> {
    to_srgb_bytes(&g.map(oklab_to_linear))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 || args[1] == "-h" {
        eprintln!("usage: brushwork IN -o OUT [--work N] [--out N] [--seed N] [--size F] [--detail F] [--thickness F] [--focus x,y,r] [--debug DIR]");
        std::process::exit(2);
    }
    let input = &args[1];
    let output: String = arg(&args, "-o", "out.jpg".to_string());
    let work: usize = arg(&args, "--work", 1200);
    let outsz: usize = arg(&args, "--out", 2400);
    let medium_str: String = arg(&args, "--medium", "oil".to_string()).to_lowercase();
    let medium = match medium_str.as_str() {
        "watercolour" | "watercolor" | "wc" => Medium::Watercolour,
        _ => Medium::Oil,
    };
    let params = Params {
        seed: arg(&args, "--seed", 1u64),
        size: arg(&args, "--size", 1.0f32),
        detail: arg(&args, "--detail", 0.5f32),
        thickness: arg(&args, "--thickness", 1.0f32),
        medium,
    };
    let mut focus = Vec::new();
    for (i, a) in args.iter().enumerate() {
        if a == "--focus" {
            if let Some(v) = args.get(i + 1) {
                let p: Vec<f32> = v.split(',').filter_map(|s| s.parse().ok()).collect();
                if p.len() == 3 {
                    focus.push(FocusPoint { x: p[0], y: p[1], r: p[2] });
                }
            }
        }
    }
    let debug: Option<String> = args.iter().position(|a| a == "--debug").and_then(|i| args.get(i + 1)).cloned();

    let img = image::open(input).expect("open input").to_rgba8();
    let (w, h) = (img.width() as usize, img.height() as usize);
    let photo = Photo { w, h, rgba: img.as_raw(), channels: 4 };
    if let Err(e) = check_photo(&photo) {
        eprintln!("bad input: {e}");
        std::process::exit(1);
    }

    let t0 = Instant::now();
    let lin = photo_to_linear(&photo, work);
    let subject = arg(&args, "--mask", String::new());
    let subject = if subject.is_empty() {
        None
    } else {
        let m = image::open(&subject).expect("open mask").to_luma8();
        let mut mask = Plane::new(m.width() as usize, m.height() as usize);
        for (i, p) in m.pixels().enumerate() {
            mask.data[i] = p.0[0] as f32 / 255.0;
        }
        let faces_path = arg(&args, "--faces", String::new());
        let faces: Vec<[f32; 4]> = std::fs::read_to_string(&faces_path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let v: Vec<f32> = l.split_whitespace().filter_map(|t| t.parse().ok()).collect();
                (v.len() >= 4).then(|| [v[0], v[1], v[2], v[3]])
            })
            .collect();
        Some(Subject { mask, faces })
    };
    let an = analyse(&lin, &focus, subject.as_ref(), 4, params.seed);
    let t1 = Instant::now();
    let pl = plan(&an, &params);
    let strokes = &pl.strokes;
    let t2 = Instant::now();
    let (ow, oh, scale) = output_size(&lin, outsz);
    let ground = if params.medium == Medium::Watercolour { brushwork::plan::paper_ground() } else { an.ground };
    let under_op = if params.medium == Medium::Watercolour { brushwork::plan::UNDERPAINT_WC } else { brushwork::plan::UNDERPAINT };
    let mut canvas = Canvas::new_with_medium(ow, oh, scale, params.seed as u32, ground, params.medium);
    canvas.attach(&pl, &an.mass_id);
    canvas.underpaint(&pl.under, under_op, params.seed as u32);
    canvas.paint_all(strokes);
    let t3 = Instant::now();
    let fin = canvas.finish(params.thickness);
    let t4 = Instant::now();
    save(&output, ow, oh, to_srgb_bytes(&fin));
    let mut per_layer = [0usize; 7];
    for s in strokes.iter() {
        per_layer[s.layer as usize] += 1;
    }
    eprintln!(
        "{}x{} -> {}x{} | strokes {} (L1 {} L2 {} L3 {} L4 {} L5 {} acc {}) | masses {} | analyse {:.2}s plan {:.2}s paint {:.2}s finish {:.2}s",
        lin.w, lin.h, ow, oh, strokes.len(), per_layer[1], per_layer[2], per_layer[3], per_layer[4], per_layer[5], per_layer[6],
        an.mass_colour.len(),
        (t1 - t0).as_secs_f32(), (t2 - t1).as_secs_f32(), (t3 - t2).as_secs_f32(), (t4 - t3).as_secs_f32()
    );

    if let Some(dir) = debug {
        std::fs::create_dir_all(&dir).ok();
        let (aw, ah) = (an.w, an.h);
        save(&format!("{dir}/masses.png"), aw, ah, lab_grid_to_bytes(&an.mass_ref));
        save(&format!("{dir}/under.png"), aw, ah, lab_grid_to_bytes(&pl.under));
        let f = an.focus.map(|v| [v, v, v]);
        save(&format!("{dir}/focus.png"), aw, ah, to_srgb_bytes(&f));
        // direction field: hue = angle, value = coherence
        let mut dirg = Grid3::new(aw, ah);
        for i in 0..aw * ah {
            let t = an.tan_coarse.data[i];
            let ang = t[1].atan2(t[0]) * 2.0;
            let c = an.coh_coarse.data[i].sqrt();
            dirg.data[i] = oklab_to_linear([0.35 + 0.4 * c, 0.12 * c * ang.cos(), 0.12 * c * ang.sin()]);
        }
        save(&format!("{dir}/direction.png"), aw, ah, to_srgb_bytes(&dirg));
        let st = an.step.map(|v| { let v = (v * 4.0).min(1.0); [v, v, v] });
        save(&format!("{dir}/edges.png"), aw, ah, to_srgb_bytes(&st));
        // flat colour (no lighting) to judge colour separately from relief
        save(&format!("{dir}/flat.jpg"), ow, oh, to_srgb_bytes(&canvas.col));
        // stroke layers progressively
        for upto in 0..=6u8 {
            let mut c = Canvas::new((ow / 2).max(1), (oh / 2).max(1), scale / 2.0, params.seed as u32, an.ground);
            c.attach(&pl, &an.mass_id);
            c.underpaint(&pl.under, brushwork::plan::UNDERPAINT, params.seed as u32);
            let sub: Vec<Stroke> = strokes.iter().filter(|s| s.layer <= upto).cloned().collect();
            c.paint_all(&sub);
            save(&format!("{dir}/layer{upto}.jpg"), (ow / 2).max(1), (oh / 2).max(1), to_srgb_bytes(&c.finish(params.thickness)));
        }
        let pal: Vec<u8> = an.palette.iter().flat_map(|p| {
            let c = oklab_to_linear(*p);
            [(linear_to_srgb(c[0]) * 255.0) as u8, (linear_to_srgb(c[1]) * 255.0) as u8, (linear_to_srgb(c[2]) * 255.0) as u8, 255]
        }).collect();
        let n = an.palette.len();
        let mut big = Vec::new();
        for _y in 0..40 {
            for x in 0..n * 40 {
                let i = x / 40;
                big.extend_from_slice(&pal[i * 4..i * 4 + 4]);
            }
        }
        save(&format!("{dir}/palette.png"), n * 40, 40, big);
        eprintln!("bands {:?} focus centre {:?}", an.band_centres, an.focus_centre);
    }
}
