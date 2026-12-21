//! 真实进程、临时游戏目录，验证跨进程恢复与独占。
use reqwest::{Client, Method};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

struct Server {
    child: Child,
    url: String,
    token: String,
    http: Client,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn command(data: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_opp-core"));
    cmd.arg("serve")
        .arg("--data-dir")
        .arg(data)
        .stdout(Stdio::null());
    cmd
}
impl Server {
    async fn start(data: &Path) -> Self {
        let port = data.join("core.port");
        let _ = fs::remove_file(&port);
        let mut server = Self {
            child: command(data).spawn().unwrap(),
            url: String::new(),
            token: String::new(),
            http: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(15))
                .build()
                .unwrap(),
        };
        let start = Instant::now();
        loop {
            assert!(server.child.try_wait().unwrap().is_none(), "服务提前退出");
            if let Some(number) = fs::read_to_string(&port)
                .ok()
                .and_then(|p| p.trim().parse::<u16>().ok())
            {
                server.url = format!("http://127.0.0.1:{number}/v1/");
                server.token = fs::read_to_string(data.join("core.token"))
                    .unwrap()
                    .trim()
                    .into();
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "服务未就绪");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        server
    }

    async fn request(&self, method: Method, path: &str, body: Value) -> Value {
        let mut req = self
            .http
            .request(method, format!("{}{path}", self.url))
            .bearer_auth(&self.token);
        if !body.is_null() {
            req = req.json(&body);
        }
        let res = req.send().await.unwrap().error_for_status().unwrap();
        res.json().await.unwrap()
    }
    async fn get(&self, path: &str) -> Value {
        self.request(Method::GET, path, Value::Null).await
    }
    async fn post(&self, path: &str, body: Value) -> Value {
        self.request(Method::POST, path, body).await
    }
}

#[tokio::test]
async fn restart_recovers_without_migrate_or_rescan() {
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().join("data");
    let stable = tmp.path().join("stable");
    let songs = stable.join("Songs").join("Fixture");
    fs::create_dir_all(&songs).unwrap();
    fs::write(songs.join("test.osu"),"osu file format v14\n[General]\nMode:0\nAudioFilename:test.mp3\n\n[Metadata]\nTitle:Test\nArtist:Artist\nCreator:Mapper\nVersion:Hard\nBeatmapID:1\nBeatmapSetID:1\n\n[Difficulty]\nCircleSize:4\nOverallDifficulty:5\nSliderMultiplier:1.4\nSliderTickRate:1\n\n[TimingPoints]\n0,500,4,2,0,100,1,0\n\n[HitObjects]\n256,192,1000,1,0,0:0:0:0:\n").unwrap();
    let cache = data.join("local-analysis");
    fs::create_dir_all(&cache).unwrap();
    fs::write(
        cache.join("sources.json"),
        json!({"stable":stable,"lazer":tmp.path().join("offline")}).to_string(),
    )
    .unwrap();
    let server = Server::start(&data).await;
    let summary = server
        .post("library/scan", json!({"client":"stable"}))
        .await;
    assert_eq!(summary["beatmap_count"], 1);
    assert_eq!(server.get("library/storage").await[0]["storage"], "json");
    let db = server
        .post(
            "local_database/initialize",
            json!({"directory":tmp.path().join("db")}),
        )
        .await;
    assert_eq!(db["phase"], "ready");
    assert_eq!(
        server.get("library/storage").await[0]["storage"],
        "database"
    );
    fs::remove_file(cache.join("stable-index.json")).unwrap();
    assert!(
        matches!(opp_core::Core::new(&data), Err(error) if error.code == "DATA_DIR_LOCK_FAILED"),
        "已启动的 CLI 和嵌入式宿主不能共享写入目录"
    );
    drop(server); // 模拟意外中止，留下 core.lock 与已提交的 WAL。
    let server = Server::start(&data).await;
    assert_eq!(
        server.get("local_database").await["database_uuid"],
        db["database_uuid"]
    );
    assert_eq!(server.get("library/index_status").await["phase"], "ready");
    assert_eq!(server.get("library/summary?client=stable").await, summary);
    let ids = json!({"client":"stable","ids":[1,2]});
    let states = server.post("library/beatmap_presence", ids.clone()).await;
    assert_eq!(states[0]["status"], "present");
    assert_eq!(states[1]["status"], "missing");
    drop(server);
    fs::rename(&stable, tmp.path().join("unplugged")).unwrap();
    let server = Server::start(&data).await;
    let states = server.post("library/beatmap_presence", ids).await;
    assert!(
        states
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["status"] == "unknown")
    );
    assert!(server.get("library/summary?client=stable").await.is_null());
}
