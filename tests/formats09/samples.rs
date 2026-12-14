//! Small, deterministic fixtures. No downloads, Studio exports or codec tools.
use image::{ImageFormat, Rgb, RgbImage};
use serde_json::json;
use std::io::Cursor;

pub fn raster(format: ImageFormat, left: [u8; 3], right: [u8; 3]) -> Vec<u8> {
    let pixels = RgbImage::from_fn(16, 8, |x, _| Rgb(if x < 8 { left } else { right }));
    let mut out = Cursor::new(Vec::new());
    pixels.write_to(&mut out, format).unwrap();
    let bytes = out.into_inner();
    assert_eq!(image::guess_format(&bytes).unwrap(), format);
    let decoded = image::load_from_memory(&bytes).unwrap().to_rgb8();
    assert_eq!(decoded.dimensions(), pixels.dimensions());
    assert_ne!(decoded.get_pixel(2, 4), decoded.get_pixel(13, 4));
    bytes
}

/// One unindexed triangle. Both GLB chunks are aligned to four bytes.
pub fn triangle_glb() -> Vec<u8> {
    let positions = [0_f32, 0., 0., 1., 0., 0., 0., 1., 0.];
    let mut scene = serde_json::to_vec(&json!({
        "asset":{"version":"2.0"},
        "scene":0, "scenes":[{"nodes":[0]}], "nodes":[{"mesh":0}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":3,
                      "type":"VEC3","min":[0,0,0],"max":[1,1,0]}],
        "bufferViews":[{"buffer":0,"byteLength":36}],
        "buffers":[{"byteLength":36}]
    }))
    .unwrap();
    scene.resize(scene.len().next_multiple_of(4), b' ');
    let mut out = b"glTF".to_vec();
    out.extend(2_u32.to_le_bytes());
    out.extend((12 + 8 + scene.len() as u32 + 8 + 36).to_le_bytes());
    out.extend((scene.len() as u32).to_le_bytes());
    out.extend(b"JSON");
    out.extend(scene);
    out.extend(36_u32.to_le_bytes());
    out.extend(b"BIN\0");
    out.extend(positions.into_iter().flat_map(f32::to_le_bytes));
    out
}

/// Handwritten ASCII FBX fragment. Storage only, no claim of FBX interoperability.
pub const FBX: &str = r#"; FBX 7.4.0 project file
FBXHeaderExtension:  {
    FBXHeaderVersion: 1003
    FBXVersion: 7400
}
Objects:  {
    Geometry: 1, "Geometry::Triangle", "Mesh" {
        Vertices: *9 {
            a: 0,0,0,1,0,0,0,1,0
        }
        PolygonVertexIndex: *3 {
            a: 0,1,-3
        }
    }
    Model: 2, "Model::Triangle", "Mesh" {
        Version: 232
    }
}
Connections:  {
    C: "OO",1,2
    C: "OO",2,0
}
"#;

/// RIFF/WAVE, 8-bit unsigned mono PCM at 8 kHz, eight periods of a square wave.
pub fn wav() -> Vec<u8> {
    let samples = [96, 96, 96, 96, 160, 160, 160, 160].repeat(8);
    let len = samples.len() as u32;
    let mut out = b"RIFF".to_vec();
    out.extend((36 + len).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16_u32.to_le_bytes());
    out.extend(1_u16.to_le_bytes());
    out.extend(1_u16.to_le_bytes());
    out.extend(8000_u32.to_le_bytes());
    out.extend(8000_u32.to_le_bytes());
    out.extend(1_u16.to_le_bytes());
    out.extend(8_u16.to_le_bytes());
    out.extend(b"data");
    out.extend(len.to_le_bytes());
    out.extend(samples);
    out
}

/// Handwritten Roblox XML, never opened in Studio. Callers use unique literal names.
pub fn item(class: &str, name: &str, children: &str) -> String {
    format!(
        r#"<Item class="{class}" referent="{name}"><Properties><string name="Name">{name}</string></Properties>{children}</Item>"#
    )
}

pub fn roblox(items: &str) -> Vec<u8> {
    format!(
        r#"<roblox version="4"><External>null</External><External>nil</External>{items}</roblox>"#
    )
    .into_bytes()
}

pub fn animation() -> Vec<u8> {
    let frames = [0, 1].map(|t| format!(r#"<Item class="Keyframe" referent="frame{t}">
        <Properties><float name="Time">{t}</float></Properties>
        <Item class="Pose" referent="pose{t}"><Properties>
            <string name="Name">Block</string>
            <CoordinateFrame name="CFrame"><X>{t}</X><Y>0</Y><Z>0</Z>
            <R00>1</R00><R01>0</R01><R02>0</R02><R10>0</R10><R11>1</R11><R12>0</R12><R20>0</R20><R21>0</R21><R22>1</R22>
            </CoordinateFrame>
        </Properties></Item>
    </Item>"#));
    roblox(&item("KeyframeSequence", "Slide", &frames.concat()))
}
