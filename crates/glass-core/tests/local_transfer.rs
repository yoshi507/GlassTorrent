//! End-to-end core test: create a torrent from a local file, seed it from
//! one Engine, download it with a second Engine over loopback, verify bytes.
//! DHT/trackers disabled — peers are introduced directly, so this runs
//! offline and deterministically.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use glass_core::{AddOpts, Engine, Settings};

fn tempdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "glasstorrent-test-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_settings(data_dir: &PathBuf, download_dir: &PathBuf, port: u16) {
    std::fs::create_dir_all(data_dir).unwrap();
    let settings = Settings {
        download_dir: download_dir.to_string_lossy().into_owned(),
        listen_port: port,
        enable_dht: false,
        enable_trackers: false,
        ..Default::default()
    };
    settings.save(&data_dir.join("settings.json")).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn seed_and_download_over_loopback() {
    let seed_data = tempdir("seed-data");
    let seed_dl = tempdir("seed-dl");
    let leech_data = tempdir("leech-data");
    let leech_dl = tempdir("leech-dl");

    // Payload: 3 MiB of deterministic bytes.
    let payload: Vec<u8> = (0..3 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
    let payload_path = seed_dl.join("payload.bin");
    std::fs::write(&payload_path, &payload).unwrap();

    write_settings(&seed_data, &seed_dl, 0);
    write_settings(&leech_data, &leech_dl, 0);

    let seeder = Engine::new(seed_data.clone(), seed_dl.clone())
        .await
        .unwrap();
    let created = seeder
        .create_torrent(payload_path.to_str().unwrap(), vec![], true)
        .await
        .unwrap();
    let magnet = created["magnet"].as_str().unwrap().to_string();
    let seed_port = seeder.listen_port().expect("seeder listening");
    assert!(seed_port > 0);

    // Give the seeder a moment to finish checking its own file.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let seed_state = seeder.state().await;
    assert_eq!(
        seed_state.torrents.len(),
        1,
        "seeder should manage 1 torrent"
    );
    assert!(
        seed_state.torrents[0].finished,
        "seeder torrent should be finished: {:?}",
        seed_state.torrents[0].state
    );

    let leecher = Engine::new(leech_data.clone(), leech_dl.clone())
        .await
        .unwrap();
    let peer: SocketAddr = format!("127.0.0.1:{seed_port}").parse().unwrap();
    let view = leecher
        .add_source(
            &magnet,
            AddOpts {
                initial_peers: Some(vec![peer]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(view.total_bytes, payload.len() as u64);

    // Wait for completion (loopback, should be seconds).
    let mut done = false;
    for _ in 0..120 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let state = leecher.state().await;
        if state.torrents[0].finished {
            done = true;
            break;
        }
    }
    assert!(done, "download did not finish in 60s");

    let downloaded = std::fs::read(leech_dl.join("payload.bin")).unwrap();
    assert_eq!(downloaded, payload, "downloaded bytes must match payload");

    // Empty file selection must be rejected, never silently stall.
    assert!(leecher.set_only_files(view.id, Vec::new()).await.is_err());

    // Pause/resume/remove smoke.
    leecher.pause(view.id).await.unwrap();
    // Re-adding an already-managed paused torrent with paused=false
    // must unpause it.
    let readded = leecher
        .add_source(&magnet, AddOpts::default())
        .await
        .unwrap();
    assert_ne!(readded.state, "paused", "re-add should unpause");
    leecher.pause(view.id).await.unwrap();
    leecher.resume(view.id).await.unwrap();
    // Diagnostics text names the torrent and session mode.
    let diag = leecher.diagnostics_text().await;
    assert!(diag.contains("session mode:"), "{diag}");
    assert!(diag.contains("payload.bin"), "{diag}");
    leecher.remove(view.id, false).await.unwrap();
    assert_eq!(leecher.state().await.torrents.len(), 0);
}
