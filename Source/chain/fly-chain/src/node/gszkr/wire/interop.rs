//! Optional acceptance against the 0.4.6 and 0.4.7 kits and their pinned Windows
//! CPU worker. No runtime or test dependency on a system GSZKR installation.
use super::tests::{local, sharing, NOW};
use super::*;
use crate::node::gszkr::{client, verify_bundle};
use serde_json::Value;
use std::{
    env, fs,
    net::SocketAddr,
    path::{Path, PathBuf},
};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

struct Case {
    data: Value,
    stem: PathBuf,
    files: [Vec<u8>; 4],
}

const EXTENSIONS: [&str; 4] = ["gsz", "gskpoint", "gsk51", "gsrpoint"];

impl Case {
    fn read(kit: &Path, data: Value, height: u64) -> io::Result<Self> {
        let stem = kit
            .join("points")
            .join(height.to_string())
            .join(format!("GrinSight-Mainnet-{height}"));
        let mut files = [const { Vec::new() }; 4];
        for (out, ext) in files.iter_mut().zip(EXTENSIONS) {
            let path = stem.with_extension(ext);
            let expected = &data["files"][format!("GrinSight-Mainnet-{height}.{ext}")];
            let size = fs::metadata(&path)?.len();
            assert_eq!(size, expected["bytes"].as_u64().unwrap());
            assert!(size > 0 && size <= FILE_LIMIT as u64);
            *out = fs::read(path)?;
            assert_eq!(
                hex(&Sha256::digest(&out)),
                expected["sha256"].as_str().unwrap()
            );
        }
        Ok(Self { data, stem, files })
    }

    fn check_catalog(&self, offer: Offer) {
        let suffix = offer.version as u8;
        assert_eq!(
            hex(&offer.catalog()),
            self.data[format!("catalog_v{suffix}_hex")]
                .as_str()
                .unwrap()
        );
        assert_eq!(
            hex(&offer.id),
            self.data[format!("pair_id_v{suffix}")].as_str().unwrap()
        );
    }

    fn has_v1(&self) -> bool {
        !self.data["catalog_v1_hex"].is_null()
    }

    fn validate_peer(&self, source: &str, verify: bool) -> io::Result<()> {
        let mut peer = Peer {
            source,
            dial: local,
            stop: &AtomicBool::new(false),
            traffic: &Traffic::default(),
            end: deadline(ROUND)?,
        };
        let hello = {
            let mut response = peer.request(Version::V2, HELLO, None)?;
            let _instance = fixed::<16>(&mut response)?;
            let legacy = u64::from_be_bytes(fixed(&mut response)?);
            assert_eq!(read_header(&mut response)?, (Version::V2, CATALOG | REPLY));
            let offer = Offer::decode(Version::V2, &mut response)?;
            response.eof()?;
            assert_eq!(legacy, if self.has_v1() { offer.height } else { 0 });
            self.check_catalog(offer);
            offer
        };
        for version in [Version::V1, Version::V2] {
            if version == Version::V1 && !self.has_v1() {
                assert_eq!(
                    peer.catalog(version).unwrap_err().kind(),
                    io::ErrorKind::Unsupported
                );
                continue;
            }
            let offer = peer.catalog(version)?;
            self.check_catalog(offer);
            if version == Version::V2 {
                assert_eq!(hello, offer);
            } else {
                assert_ne!(hello.id, offer.id);
            }
            let candidate = peer.files(offer)?;
            for (got, expected) in [&candidate.m3, &candidate.m5, &candidate.m51, &candidate.m6]
                .into_iter()
                .zip(&self.files)
            {
                assert!(got == expected, "file changed in transit");
            }
            if verify {
                let (pair, range) =
                    client::authenticate(candidate, NOW).map_err(io::Error::other)?;
                assert_eq!(pair.header().height, offer.height);
                assert!(pair.export_history().is_some());
                assert!(range.raw() == self.files[3]);
            }
            println!(
                "GSZKR H={} v{} catalog={} all four parts match",
                offer.height,
                version as u8,
                hex(&offer.id)
            );
        }
        Ok(())
    }
}

struct Fixture {
    kit: &'static str,
    worker: &'static str,
    sha256: &'static str,
    heights: &'static [u64],
}

const V046: Fixture = Fixture {
    kit: "GSZKR_046_KIT",
    worker: "GSZKR_046_WORKER",
    sha256: "289443ecc2690e540c60b89b61b98907782935cea75326fb2f9888f8d56d6a2c",
    heights: &[4_149_868, 4_149_869, 4_149_902, 4_149_903],
};
const V047: Fixture = Fixture {
    kit: "GSZKR_047_KIT",
    worker: "GSZKR_047_WORKER",
    sha256: "9a8e01172e4ee7bc9253cbfa4d0ed676696daca6e71dda8bfba93f35d43093dd",
    heights: &[4_149_868, 4_149_869, 4_149_902, 4_149_903, 4_149_904],
};

fn each_case(fixture: &Fixture, mut run: impl FnMut(Case) -> io::Result<()>) -> io::Result<()> {
    let kit = PathBuf::from(env::var_os(fixture.kit).expect(fixture.kit));
    let vectors: Value = serde_json::from_slice(&fs::read(kit.join("vectors.json"))?)?;
    fly_chain_headers::Net::Main.enter();
    for &height in fixture.heights {
        let data = vectors["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["height"].as_u64() == Some(height) && v["exit"] == 0)
            .unwrap();
        let case = Case::read(&kit, data.clone(), height)?;
        assert_eq!(case.has_v1(), height <= 4_149_869);
        run(case)?;
    }
    Ok(())
}

#[test]
#[ignore = "requires GSZKR_046_KIT containing public 0.4.6 points and vectors.json"]
fn all_reference_catalogs() -> io::Result<()> {
    check_catalogs(&V046)
}

#[test]
#[ignore = "requires GSZKR_047_KIT containing public 0.4.7 points and vectors.json"]
fn gszkr_047_all_reference_catalogs() -> io::Result<()> {
    check_catalogs(&V047)
}

fn check_catalogs(fixture: &Fixture) -> io::Result<()> {
    each_case(fixture, |case| {
        let [m3, m5, m51, m6] = &case.files;
        let (pair, range) = verify_bundle(m3, m5, m51, m6, NOW).map_err(io::Error::other)?;
        sharing(&pair, range.raw(), |source, _| {
            case.validate_peer(&source, false)
        })
    })
}

use std::{
    io::BufRead,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
};

// Only the child started by this test is stopped, including on assertion failures.
struct Worker(Child);
impl Drop for Worker {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

fn command(exe: &Path) -> Command {
    let mut command = Command::new(exe);
    command.arg("--node").stdin(Stdio::null());
    command
}

fn reference_server(exe: &Path, case: &Case) -> io::Result<()> {
    let mut child = Worker(
        command(exe)
            .args(["serve", "127.0.0.1:0"])
            .arg(case.stem.with_extension("gsz"))
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let stdout = child.0.stdout.take().unwrap();
    let (send, recv) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in io::BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(event) = serde_json::from_str::<Value>(&line) {
                if event["event"] == "serving" {
                    let _ = send.send(event);
                }
            }
        }
    });
    let event = recv
        .recv_timeout(Duration::from_secs(45))
        .map_err(io::Error::other)?;
    let addr: SocketAddr = event["listen"]
        .as_str()
        .unwrap()
        .parse()
        .map_err(io::Error::other)?;
    assert!(addr.ip().is_loopback() && addr.port() != 0);
    let checked = case.validate_peer(&addr.to_string(), true);
    drop(child);
    reader.join().unwrap();
    checked
}

fn reference_receiver(exe: &Path, source: &str, case: &Case) -> io::Result<()> {
    assert!(source.parse::<SocketAddr>().unwrap().ip().is_loopback());
    let dir = tempfile::tempdir()?;
    for op in ["receive", "receive-v1"] {
        let output = dir.path().join(op);
        let mut child = Worker(command(exe).args([op, source]).arg(&output).spawn()?);
        let until = deadline(ROUND)?;
        let status = loop {
            if let Some(status) = child.0.try_wait()? {
                break status;
            }
            if Instant::now() >= until {
                return Err(io::ErrorKind::TimedOut.into());
            }
            thread::sleep(Duration::from_millis(50));
        };
        if op == "receive-v1" && !case.has_v1() {
            assert!(!status.success() && !output.exists());
            continue;
        }
        assert!(status.success(), "{op} failed: {status}");
        for (ext, expected) in EXTENSIONS.into_iter().zip(&case.files) {
            let received = output
                .join(case.stem.file_name().unwrap())
                .with_extension(ext);
            assert!(fs::read(received)? == *expected);
        }
        println!(
            "GSZKR {op} H={} returned identical files",
            case.data["height"]
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires GSZKR_046_KIT and GSZKR_046_WORKER pointing at the kit's Windows cpu.exe"]
fn reference_worker_both_directions() -> io::Result<()> {
    both_directions(&V046)
}

#[test]
#[ignore = "requires GSZKR_047_KIT and GSZKR_047_WORKER pointing at the kit's Windows cpu.exe"]
fn gszkr_047_reference_worker_both_directions() -> io::Result<()> {
    both_directions(&V047)
}

fn both_directions(fixture: &Fixture) -> io::Result<()> {
    let exe = PathBuf::from(env::var_os(fixture.worker).expect(fixture.worker));
    assert!(exe.is_absolute());
    let mut hash = Sha256::new();
    io::copy(&mut fs::File::open(&exe)?, &mut hash)?;
    assert_eq!(hex(&hash.finalize()), fixture.sha256);
    each_case(fixture, |case| {
        reference_server(&exe, &case)?;
        let [m3, m5, m51, m6] = &case.files;
        let (pair, range) = verify_bundle(m3, m5, m51, m6, NOW).map_err(io::Error::other)?;
        sharing(&pair, range.raw(), |source, _| {
            reference_receiver(&exe, &source, &case)
        })
    })
}
