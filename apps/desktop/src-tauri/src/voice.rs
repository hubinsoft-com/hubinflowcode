// 음성 입력: 마이크 녹음 → 이 Mac에서 Cohere Transcribe 2로 받아쓰기 (음성은 메모리에만 두고 밖으로 보내지 않는다)
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use sha2::{Digest, Sha256};
use transcribe_cpp::{Model, RunOptions, Session, TranscriptStyle};

const MODEL_FILE: &str = "cohere-transcribe-2.0-Q4_K_M.gguf";
/// 커밋을 고정해 저장소가 바뀌어도 같은 파일을 받는다
const MODEL_URL: &str =
    "https://huggingface.co/handy-computer/cohere-transcribe-2.0-gguf/resolve/c5ee570b152bafdede71a08da15a10526d889209/cohere-transcribe-2.0-Q4_K_M.gguf";
const MODEL_SIZE: u64 = 1_404_711_296;
const MODEL_SHA256: &str = "27ce7f9d9a69bf00353e8d69a17a4a79f070fad993a3e836ab76514589da8890";

/// 모델이 받는 표본율
const RATE: u32 = 16_000;
/// 화면이 멈추라고 하지 않아도 마이크를 끄는 시간 (화면은 5분에 먼저 멈춘다)
const MAX_RECORDING: Duration = Duration::from_secs(5 * 60 + 5);

pub fn model_path(home: &Path) -> PathBuf {
    home.join("models").join(MODEL_FILE)
}

pub fn model_ready(home: &Path) -> bool {
    std::fs::metadata(model_path(home)).is_ok_and(|m| m.len() == MODEL_SIZE)
}

#[derive(Default)]
pub struct Voice {
    recording: Mutex<Option<Recording>>,
    next_id: AtomicU64,
    downloading: AtomicBool,
    cancel_download: AtomicBool,
}

struct Recording {
    id: u64,
    samples: Arc<Mutex<Vec<f32>>>,
    rate: u32,
    /// 버리면 녹음 스레드가 끝나고 마이크가 꺼진다
    _stop: mpsc::Sender<()>,
    model: JoinHandle<Result<Session, String>>,
}

impl Voice {
    /// 녹음을 시작한다. 말하는 동안 모델을 불러온다. 이전 녹음이 남아 있으면 버린다.
    pub fn start(&self, home: &Path, level: impl Fn(f32) + Send + 'static) -> Result<u64, String> {
        if !model_ready(home) {
            return Err("음성 모델이 없습니다".into());
        }
        let samples = Arc::new(Mutex::new(Vec::new()));
        let (stop, stopped) = mpsc::channel();
        let rate = record(samples.clone(), stopped, level)?;
        Ok(self.begin(home, samples, rate, stop))
    }

    /// 마이크 대신 이미 있는 소리로 시작한다 (자가 테스트)
    pub fn start_with(&self, home: &Path, pcm: Vec<f32>, rate: u32) -> u64 {
        self.begin(home, Arc::new(Mutex::new(pcm)), rate, mpsc::channel().0)
    }

    fn begin(&self, home: &Path, samples: Arc<Mutex<Vec<f32>>>, rate: u32, stop: mpsc::Sender<()>) -> u64 {
        let path = model_path(home);
        let model = std::thread::spawn(move || Model::load(&path).and_then(|m| m.session()).map_err(|e| format!("음성 모델을 불러오지 못했습니다: {e}")));
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        *self.recording.lock().unwrap() = Some(Recording { id, samples, rate, _stop: stop, model });
        id
    }

    fn take(&self, id: u64) -> Option<Recording> {
        self.recording.lock().unwrap().take_if(|r| r.id == id)
    }

    pub fn cancel(&self, id: u64) {
        self.take(id);
    }

    /// 녹음을 끝내고 글로 바꾼다. 들린 말이 없으면 빈 글.
    pub fn finish(&self, id: u64) -> Result<String, String> {
        let Recording { samples, rate, _stop: stop, model, .. } = self.take(id).ok_or("녹음이 이미 끝났습니다")?;
        drop(stop);
        let pcm = resample(&std::mem::take(&mut *samples.lock().unwrap()), rate);
        let mut session = model.join().map_err(|_| "음성 모델을 불러오다 멈췄습니다")??;
        // 잘못 누른 짧은 소리는 변환하지 않는다
        if pcm.len() < RATE as usize / 5 {
            return Ok(String::new());
        }
        let options = RunOptions { language: language_for(pcm.len()).map(Into::into), transcript_style: TranscriptStyle::Clean, ..Default::default() };
        let out = session.run(&pcm, &options).map_err(|e| format!("받아쓰지 못했습니다: {e}"))?;
        Ok(one_line(&out.text))
    }

    /// 모델을 받는다. 끊기면 이어 받고, 다 받으면 해시를 확인한 뒤 제자리에 둔다.
    pub fn download(&self, home: &Path, progress: impl Fn(f64)) -> Result<(), String> {
        if model_ready(home) {
            return Ok(());
        }
        if self.downloading.swap(true, Ordering::SeqCst) {
            return Err("이미 받는 중입니다".into());
        }
        self.cancel_download.store(false, Ordering::SeqCst);
        let r = fetch(MODEL_URL, &model_path(home), MODEL_SIZE, MODEL_SHA256, &self.cancel_download, progress);
        self.downloading.store(false, Ordering::SeqCst);
        r
    }

    pub fn cancel_download(&self) {
        self.cancel_download.store(true, Ordering::SeqCst);
    }
}

/// 4초보다 짧으면 자동 감지가 부정확해 한국어로 고정하고, 길면 영어가 섞인 말에 나은 자동으로 둔다
fn language_for(samples: usize) -> Option<&'static str> {
    (samples < 4 * RATE as usize).then_some("ko")
}

/// 줄바꿈·제어 문자를 공백으로 바꿔 한 줄로 만든다 (붙여넣기 모드가 없는 셸에서 줄바꿈은 곧 실행이다)
fn one_line(text: &str) -> String {
    text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

/// 기본 마이크를 열어 모노로 모은다. 스트림은 만든 스레드에 두고, stopped의 짝이 사라지면 닫는다. 반환: 표본율
fn record(samples: Arc<Mutex<Vec<f32>>>, stopped: mpsc::Receiver<()>, level: impl Fn(f32) + Send + 'static) -> Result<u32, String> {
    let (ready_tx, ready_rx) = mpsc::channel();
    std::thread::spawn(move || {
        let peak = Arc::new(Mutex::new(0f32));
        let open = || -> Result<(cpal::Stream, u32), String> {
            let device = cpal::default_host().default_input_device().ok_or("마이크를 찾지 못했습니다")?;
            let config = device.default_input_config().map_err(|e| format!("마이크를 열지 못했습니다: {e}"))?;
            let (channels, rate) = (config.channels() as usize, config.sample_rate());
            let peak = peak.clone();
            let stream = device
                .build_input_stream(
                    config.into(),
                    move |data: &[f32], _: &cpal::InputCallbackInfo| {
                        let mut out = samples.lock().unwrap();
                        let mut p = peak.lock().unwrap();
                        for frame in data.chunks_exact(channels) {
                            let v = frame.iter().sum::<f32>() / channels as f32;
                            *p = p.max(v.abs());
                            out.push(v);
                        }
                    },
                    |e| tracing::warn!("microphone: {e}"),
                    None,
                )
                .map_err(|e| format!("마이크를 열지 못했습니다: {e}"))?;
            stream.play().map_err(|e| format!("마이크를 켜지 못했습니다: {e}"))?;
            Ok((stream, rate))
        };
        let _stream = match open() {
            Ok((stream, rate)) => {
                let _ = ready_tx.send(Ok(rate));
                stream
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
                return;
            }
        };
        let end = Instant::now() + MAX_RECORDING;
        while Instant::now() < end && matches!(stopped.recv_timeout(Duration::from_millis(60)), Err(mpsc::RecvTimeoutError::Timeout)) {
            level(std::mem::take(&mut *peak.lock().unwrap()));
        }
    });
    ready_rx.recv().map_err(|_| "마이크를 열다 멈췄습니다".to_string())?
}

/// 16비트 WAV의 첫 채널과 표본율 (자가 테스트)
pub fn read_wav(path: &Path) -> Result<(Vec<f32>, u32), String> {
    let mut r = hound::WavReader::open(path).map_err(|e| e.to_string())?;
    let spec = r.spec();
    let pcm = r.samples::<i16>().step_by(spec.channels as usize).map(|s| s.map(|v| v as f32 / 32768.0)).collect::<Result<_, _>>();
    Ok((pcm.map_err(|e| e.to_string())?, spec.sample_rate))
}

/// 16kHz로 바꾼다 (Hann 창 sinc). 8kHz 위의 소리는 걸러 낮은 소리로 접히지 않게 한다.
fn resample(input: &[f32], from: u32) -> Vec<f32> {
    if from == RATE {
        return input.to_vec();
    }
    let step = from as f64 / RATE as f64;
    // 낮은 쪽 표본율의 절반 조금 아래에서 자른다 (입력 표본당 주기 단위)
    let cutoff = 0.5 * 0.92 * (1.0 / step).min(1.0);
    let half = 16.0 * step.max(1.0);
    (0..(input.len() as f64 / step) as usize)
        .map(|i| {
            let center = i as f64 * step;
            let first = (center - half).ceil().max(0.0) as usize;
            let last = ((center + half).floor() as usize).min(input.len() - 1);
            let (mut sum, mut weights) = (0.0, 0.0);
            for (j, x) in input.iter().enumerate().take(last + 1).skip(first) {
                let d = j as f64 - center;
                let a = std::f64::consts::TAU * cutoff * d;
                let sinc = if a.abs() < 1e-9 { 1.0 } else { a.sin() / a };
                let w = sinc * (0.5 + 0.5 * (std::f64::consts::PI * d / half).cos());
                sum += w * *x as f64;
                weights += w;
            }
            (sum / weights) as f32
        })
        .collect()
}

fn fetch(url: &str, dest: &Path, size: u64, sha256: &str, cancel: &AtomicBool, progress: impl Fn(f64)) -> Result<(), String> {
    let part = dest.with_extension("part");
    std::fs::create_dir_all(dest.parent().unwrap()).map_err(|e| e.to_string())?;
    let have = || std::fs::metadata(&part).map_or(0, |m| m.len());
    let mut error = String::new();
    for _ in 0..5 {
        if have() >= size {
            break;
        }
        let mut child = crate::quiet(&mut Command::new("curl"))
            .args(["-sSfL", "-C", "-", "--connect-timeout", "20", "--speed-limit", "1024", "--speed-time", "30", "-o"])
            .arg(&part)
            .arg(url)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("curl: {e}"))?;
        let status = loop {
            if cancel.load(Ordering::SeqCst) {
                stop(&mut child);
                return Err("취소했습니다".into());
            }
            progress(have() as f64 / size as f64);
            if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
                break s;
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        if !status.success() {
            error.clear();
            let _ = child.stderr.take().unwrap().read_to_string(&mut error);
        }
    }
    if have() < size {
        return Err(format!("모델을 다 받지 못했습니다. 다시 하면 이어서 받습니다. {}", error.trim()));
    }
    let mut hash = Sha256::new();
    let mut file = std::fs::File::open(&part).map_err(|e| e.to_string())?;
    let mut buf = vec![0; 1 << 20];
    loop {
        match file.read(&mut buf).map_err(|e| e.to_string())? {
            0 => break,
            n => hash.update(&buf[..n]),
        }
    }
    let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != sha256 {
        let _ = std::fs::remove_file(&part);
        return Err("받은 모델 파일이 올바르지 않아 지웠습니다. 다시 받아 주세요".into());
    }
    std::fs::rename(&part, dest).map_err(|e| e.to_string())
}

fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// 마이크를 써도 되는지. 아직 묻지 않았으면 macOS가 묻고, 답할 때까지 기다린다.
#[cfg(target_os = "macos")]
pub fn microphone_allowed() -> bool {
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
    // SAFETY: AVFoundation이 늘 내보내는 상수이고, 두 메서드는 아무 스레드에서나 불러도 된다
    unsafe {
        let Some(audio) = AVMediaTypeAudio else { return false };
        match AVCaptureDevice::authorizationStatusForMediaType(audio) {
            AVAuthorizationStatus::Authorized => true,
            AVAuthorizationStatus::NotDetermined => {
                let (tx, rx) = mpsc::channel();
                let answer = block2::RcBlock::new(move |ok: objc2::runtime::Bool| {
                    let _ = tx.send(ok.as_bool());
                });
                AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &answer);
                rx.recv().unwrap_or(false)
            }
            _ => false,
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub fn microphone_allowed() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f64, rate: u32) -> Vec<f32> {
        (0..rate).map(|i| (std::f64::consts::TAU * hz * i as f64 / rate as f64).sin() as f32).collect()
    }

    fn rms(x: &[f32]) -> f32 {
        // 양 끝은 창이 잘리므로 가운데만 본다
        let x = &x[x.len() / 10..x.len() * 9 / 10];
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn resample_keeps_speech_and_removes_aliases() {
        for rate in [48_000, 44_100, 24_000, 8_000] {
            let out = resample(&sine(1_000.0, rate), rate);
            assert!(out.len().abs_diff(RATE as usize) <= 1, "{rate}: {}", out.len());
            let want = sine(1_000.0, RATE);
            let worst = out.iter().zip(&want).skip(1600).take(12_800).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(worst < 0.02, "{rate}: {worst}");
        }
        // 12kHz는 16kHz 표본에 담을 수 없다 → 4kHz로 접히지 않고 사라져야 한다
        assert!(rms(&resample(&sine(12_000.0, 48_000), 48_000)) < 0.01);
        assert!(resample(&[], 48_000).is_empty());
    }

    #[test]
    fn transcript_becomes_one_line() {
        assert_eq!(one_line(" 테스트\r\n돌려 줘.\u{1b}[201~\n"), "테스트 돌려 줘. [201~");
        assert_eq!(one_line(" \n"), "");
    }

    #[test]
    fn short_speech_is_korean_long_is_auto() {
        assert_eq!(language_for(3 * RATE as usize), Some("ko"));
        assert_eq!(language_for(5 * RATE as usize), None);
    }

    #[test]
    fn cancel_only_drops_its_own_recording() {
        let dir = tempfile::tempdir().unwrap();
        let v = Voice::default();
        let a = v.start_with(dir.path(), vec![0.0; 16_000], RATE);
        let b = v.start_with(dir.path(), vec![0.0; 16_000], RATE);
        v.cancel(a);
        assert!(v.finish(a).is_err());
        // b는 남아 있고, 모델이 없으니 그 이유를 알려 준다
        assert!(v.finish(b).unwrap_err().contains("불러오지 못했습니다"));
    }

    #[test]
    fn fetch_resumes_verifies_and_rejects_bad_files() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.bin");
        let body = vec![7u8; 100_000];
        std::fs::write(&src, &body).unwrap();
        // file:///tmp/x, Windows는 file:///C:/x
        let url = format!("file:///{}", src.display().to_string().replace('\\', "/").trim_start_matches('/'));
        let sha: String = Sha256::digest(&body).iter().map(|b| format!("{b:02x}")).collect();
        let dest = dir.path().join("models/m.gguf");
        let go = AtomicBool::new(false);

        assert!(fetch(&url, &dest, 100_000, "00", &go, |_| {}).is_err());
        assert!(!dest.exists() && !dest.with_extension("part").exists());

        std::fs::write(dest.with_extension("part"), &body[..40_000]).unwrap();
        fetch(&url, &dest, 100_000, &sha, &go, |_| {}).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), body);

        let other = dir.path().join("models/n.gguf");
        assert!(fetch(&url, &other, 100_000, &sha, &AtomicBool::new(true), |_| {}).is_err());
        assert!(!other.exists());
    }

    /// 실제 모델로 확인: HFC_VOICE_HOME=<models 폴더가 든 곳> HFC_VOICE_WAV=<wav> cargo test -p hfc-desktop -- --ignored real_model
    #[test]
    #[ignore]
    fn real_model_transcribes() {
        let home = PathBuf::from(std::env::var("HFC_VOICE_HOME").unwrap());
        let (pcm, rate) = read_wav(Path::new(&std::env::var("HFC_VOICE_WAV").unwrap())).unwrap();
        let v = Voice::default();
        let id = v.start_with(&home, pcm, rate);
        let text = v.finish(id).unwrap();
        println!("{text}");
        assert!(!text.is_empty());
    }
}
