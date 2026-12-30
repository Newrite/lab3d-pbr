use super::*;
use std::io::Cursor;
use std::net::TcpListener;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

#[test]
fn changed_source_preserves_pins_and_rejects_replacement() -> Result<()> {
    let host = TcpListener::bind("127.0.0.1:0")?;
    let api = format!("http://{}", host.local_addr()?);
    let base = api.clone();
    let version = Arc::new(AtomicU8::new(1));
    let state = version.clone();
    std::thread::spawn(move || {
        for socket in host.incoming() {
            let Ok(mut stream) = socket else { break };
            let mut buf = [0; 4096];
            if stream.read(&mut buf).unwrap_or_default() == 0 {
                continue;
            }
            let request = String::from_utf8_lossy(&buf);
            let n = state.load(Ordering::SeqCst);
            let mut png = Cursor::new(Vec::new());
            image::GrayImage::from_pixel(8, 8, image::Luma([n]))
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            let body = if request.starts_with("GET /info/") {
                json!({"type":1,"name":"Fixture","files_hash":n.to_string()})
                    .to_string()
                    .into_bytes()
            } else if request.starts_with("GET /files/") {
                json!({"Rough":{"1k":{"png":{"url":format!("{base}/rough.png"),"size":png.get_ref().len()}}}}).to_string().into_bytes()
            } else {
                png.into_inner()
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(&body).unwrap();
            if n == 0 {
                break;
            }
        }
    });
    let tmp = tempfile::tempdir()?;
    let mut a = App::test(tmp.path());
    a.test_api = Some(api.clone());
    let param = Select {
        maps: vec!["roughness".into()],
        ..Default::default()
    };
    let lock = tmp.path().join("old.lock.json");
    let old = a.plan("polyhaven:fixture", &param, true)?;
    let first = a.fetch(old.clone(), true, Some(&lock), None, None)?;
    let original = fs::read(&lock)?;
    // Early 1.0 documents predate the kind selector.
    let mut legacy = old.clone();
    legacy["requested"].as_object_mut().unwrap().remove("kind");
    check_doc(&legacy, "plan")?;
    let native = Select {
        kind: "auto".into(),
        file: vec!["rough.png".into()],
        ..Default::default()
    };
    let raw = a.plan("polyhaven:fixture", &native, false)?;
    let saved = a.fetch(raw.clone(), false, None, None, None)?;
    let (path, manifest) = a.lookup(s(&saved["snapshot"]), false)?;
    verify(&path, &manifest, None)?;
    a.offline = true;
    let reused = a.fetch(raw, false, None, Some(0), None)?;
    assert_eq!(saved["snapshot"], reused["snapshot"]);
    fs::write(path.join(s(&manifest["maps"][0]["path"])), b"changed")?;
    assert!(verify(&path, &manifest, None).is_err());
    a.offline = false;
    version.store(2, Ordering::SeqCst);
    let mut b = App::test(&tmp.path().join("other"));
    b.test_api = Some(api);
    let e = b.restore(&lock, None, None).unwrap_err();
    ensure!(e.to_string().contains("PIN_UNAVAILABLE"), "{e:#}");
    assert!(b.local().is_empty());
    assert!(
        b.fetch(old, false, None, None, None)
            .unwrap_err()
            .to_string()
            .contains("PLAN_CHANGED")
    );
    let new = a.plan("polyhaven:fixture", &param, true)?;
    let second = a.fetch(new, true, None, None, None)?;
    assert_ne!(first["snapshot"], second["snapshot"]);
    assert_eq!(a.local().len(), 2);
    a.offline = true;
    let (d, v) = a.lookup(s(&first["snapshot"]), true)?;
    verify(&d, &v, Some(&pin(&lock)?))?;
    assert_eq!(fs::read(&lock)?, original);
    version.store(0, Ordering::SeqCst);
    let _ = a
        .test_api
        .as_ref()
        .and_then(|u| std::net::TcpStream::connect(&u[7..]).ok())
        .and_then(|mut s| s.write_all(b"GET /stop HTTP/1.0\r\n\r\n").ok());
    Ok(())
}
#[test]
fn physical_size_and_nonoverlapping_storage() -> Result<()> {
    let c = card("polyhaven", "test", &json!({"dimensions":[2000,1000]}))?;
    assert_eq!(c["coverage"]["width_m"], 2.);
    assert_eq!(c["coverage"]["height_m"], 1.);
    assert!(card("ambientcg", "test", &json!({}))?["coverage"]["width_m"].is_null());
    let tmp = tempfile::tempdir()?;
    assert!(paths_overlap(
        &tmp.path().join("A"),
        &tmp.path().join("a/b")
    )?);
    Ok(())
}
#[test]
fn original_files_follow_shared_companions_once() -> Result<()> {
    let bin = json!({"url":"https://dl.polyhaven.org/demo.bin","size":8});
    let raw = json!({"gltf":{"1k":{"gltf":{"url":"https://dl.polyhaven.org/demo_1k.gltf","include":{"demo.bin":bin}}},"2k":{"gltf":{"url":"https://dl.polyhaven.org/demo_2k.gltf","include":{"demo.bin":bin}}}}});
    let (downloads, _) = files::inventory("polyhaven", &raw)?;
    let card = card("polyhaven", "demo", &json!({"type":2}))?;
    let info = json!({"asset_key":"polyhaven:demo","downloads":downloads});
    let mut sel = Select {
        kind: "model".into(),
        format: "gltf".into(),
        ..Default::default()
    };
    let make = |sel: &Select| native::plan(&info, sel, card.clone());
    let plan = make(&sel)?;
    check_doc(&plan, "plan")?;
    assert_eq!(list(&plan["files"]).len(), 2);
    sel.no_dependencies = true;
    assert_eq!(list(&make(&sel)?["files"]).len(), 1);
    sel.no_dependencies = false;
    sel.all_files = true;
    let all = make(&sel)?;
    assert_eq!(all["resolution"], "mixed");
    assert_eq!(list(&all["files"]).len(), 3);
    sel.all_files = false;
    sel.file = vec!["demo_2k.gltf".into(), "demo_1k.gltf".into()];
    assert_eq!(make(&sel)?["variant_id"], all["variant_id"]);
    sel.file.push("unknown".into());
    assert!(make(&sel).is_err());
    Ok(())
}
