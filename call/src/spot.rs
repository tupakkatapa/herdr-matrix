//! The keyword spotter of sherpa-onnx, through its C API: a small
//! streaming model that decodes only the keyword.

use std::ffi::{CStr, CString};
use std::path::Path;
use std::ptr::null;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};

use super::{HEAR_RATE, samples};

/// How long a keyword is taken to be when the spotter gives no times, in
/// ms
const UNTIMED_MS: u32 = 1000;

/// The files of the model in its directory
const ENCODER: &str = "encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx";
const DECODER: &str = "decoder-epoch-12-avg-2-chunk-16-left-64.onnx";
const JOINER: &str = "joiner-epoch-12-avg-2-chunk-16-left-64.int8.onnx";
const TOKENS: &str = "tokens.txt";

mod ffi {
    use std::ffi::c_char;

    #[repr(C)]
    pub struct Transducer {
        pub encoder: *const c_char,
        pub decoder: *const c_char,
        pub joiner: *const c_char,
    }

    #[repr(C)]
    pub struct Paraformer {
        pub encoder: *const c_char,
        pub decoder: *const c_char,
    }

    #[repr(C)]
    pub struct Single {
        pub model: *const c_char,
    }

    #[repr(C)]
    pub struct OnlineModel {
        pub transducer: Transducer,
        pub paraformer: Paraformer,
        pub zipformer2_ctc: Single,
        pub tokens: *const c_char,
        pub num_threads: i32,
        pub provider: *const c_char,
        pub debug: i32,
        pub model_type: *const c_char,
        pub modeling_unit: *const c_char,
        pub bpe_vocab: *const c_char,
        pub tokens_buf: *const c_char,
        pub tokens_buf_size: i32,
        pub nemo_ctc: Single,
        pub t_one_ctc: Single,
    }

    #[repr(C)]
    pub struct Features {
        pub sample_rate: i32,
        pub feature_dim: i32,
    }

    #[repr(C)]
    pub struct Config {
        pub features: Features,
        pub model: OnlineModel,
        pub max_active_paths: i32,
        pub num_trailing_blanks: i32,
        pub keywords_score: f32,
        pub keywords_threshold: f32,
        pub keywords_file: *const c_char,
        pub keywords_buf: *const c_char,
        pub keywords_buf_size: i32,
    }

    #[repr(C)]
    pub struct Found {
        pub keyword: *const c_char,
        pub tokens: *const c_char,
        pub tokens_arr: *const *const c_char,
        pub count: i32,
        pub timestamps: *const f32,
        pub start_time: f32,
        pub json: *const c_char,
    }

    pub enum Spotter {}
    pub enum Stream {}

    #[link(name = "sherpa-onnx-c-api")]
    unsafe extern "C" {
        pub fn SherpaOnnxCreateKeywordSpotter(config: *const Config) -> *const Spotter;
        pub fn SherpaOnnxDestroyKeywordSpotter(spotter: *const Spotter);
        pub fn SherpaOnnxCreateKeywordStream(spotter: *const Spotter) -> *const Stream;
        pub fn SherpaOnnxDestroyOnlineStream(stream: *const Stream);
        pub fn SherpaOnnxOnlineStreamAcceptWaveform(
            stream: *const Stream,
            sample_rate: i32,
            samples: *const f32,
            n: i32,
        );
        pub fn SherpaOnnxIsKeywordStreamReady(
            spotter: *const Spotter,
            stream: *const Stream,
        ) -> i32;
        pub fn SherpaOnnxDecodeKeywordStream(spotter: *const Spotter, stream: *const Stream);
        pub fn SherpaOnnxGetKeywordResult(
            spotter: *const Spotter,
            stream: *const Stream,
        ) -> *const Found;
        pub fn SherpaOnnxDestroyKeywordResult(found: *const Found);
    }
}

/// What hears the keyword in the owner's audio at `HEAR_RATE`.
pub trait Spot {
    /// Hears `samples`: when they end the keyword, how many samples back
    /// from their end it started.
    fn push(&mut self, samples: &[i16]) -> Option<usize>;
    /// Forgets what it heard.
    fn reset(&mut self);
}

/// The spotter of one keyword, and the stream it hears.
pub struct Spotter {
    handle: *const ffi::Spotter,
    stream: *const ffi::Stream,
    /// The samples of the stream so far
    fed: usize,
}

/// The tokens of `tokens.txt` in `model`.
fn vocabulary(model: &Path) -> Result<Vec<String>> {
    let path = model.join(TOKENS);
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    Ok(text
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect())
}

impl Spotter {
    /// The spotter of `keyword`, tokens of the model in the directory
    /// `model`, which triggers at `threshold`, from 0 to 1.
    ///
    /// # Errors
    /// When `keyword` has a token the model does not know, on which the
    /// library would exit, or the model cannot load.
    pub fn new(model: &Path, keyword: &str, threshold: f32) -> Result<Self> {
        let known = vocabulary(model)?;
        let tokens: Vec<&str> = keyword.split_whitespace().collect();
        if tokens.is_empty() {
            bail!("the keyword has no tokens");
        }
        if let Some(token) = tokens.iter().find(|t| !known.iter().any(|k| k == *t)) {
            bail!("the keyword has the token {token}, which the model does not know");
        }
        if !(0.0..=1.0).contains(&threshold) {
            bail!("the keyword threshold {threshold} is not from 0 to 1");
        }
        let path =
            |file: &str| CString::new(model.join(file).into_os_string().into_encoded_bytes());
        let (encoder, decoder, joiner, vocabulary) =
            (path(ENCODER)?, path(DECODER)?, path(JOINER)?, path(TOKENS)?);
        let cpu = CString::new("cpu")?;
        let keyword = CString::new(tokens.join(" "))?;
        let none = || ffi::Single { model: null() };
        let config = ffi::Config {
            features: ffi::Features {
                sample_rate: i32::try_from(HEAR_RATE)?,
                feature_dim: 80,
            },
            model: ffi::OnlineModel {
                transducer: ffi::Transducer {
                    encoder: encoder.as_ptr(),
                    decoder: decoder.as_ptr(),
                    joiner: joiner.as_ptr(),
                },
                paraformer: ffi::Paraformer {
                    encoder: null(),
                    decoder: null(),
                },
                zipformer2_ctc: none(),
                tokens: vocabulary.as_ptr(),
                num_threads: 1,
                provider: cpu.as_ptr(),
                debug: 0,
                model_type: null(),
                modeling_unit: null(),
                bpe_vocab: null(),
                tokens_buf: null(),
                tokens_buf_size: 0,
                nemo_ctc: none(),
                t_one_ctc: none(),
            },
            max_active_paths: 4,
            num_trailing_blanks: 1,
            keywords_score: 1.0,
            keywords_threshold: threshold,
            keywords_file: null(),
            keywords_buf: keyword.as_ptr(),
            keywords_buf_size: i32::try_from(keyword.as_bytes().len())?,
        };
        // SAFETY: each pointer in `config` lives until the call returns, and
        // the library copies what it keeps
        let handle = unsafe { ffi::SherpaOnnxCreateKeywordSpotter(&raw const config) };
        if handle.is_null() {
            bail!("the keyword model in {} does not load", model.display());
        }
        // SAFETY: `handle` is a live spotter
        let stream = unsafe { ffi::SherpaOnnxCreateKeywordStream(handle) };
        if stream.is_null() {
            // SAFETY: `handle` is live, and dropped once
            unsafe { ffi::SherpaOnnxDestroyKeywordSpotter(handle) };
            bail!("the keyword spotter makes no stream");
        }
        Ok(Self {
            handle,
            stream,
            fed: 0,
        })
    }

    /// When the stream decoded the keyword, the sample of the stream it
    /// started at; without the times of its tokens, `UNTIMED_MS` before
    /// the end of the stream.
    fn decode(&mut self) -> Option<usize> {
        let mut start = None;
        // SAFETY: `handle` and `stream` are live, and each result is
        // destroyed once read
        unsafe {
            while ffi::SherpaOnnxIsKeywordStreamReady(self.handle, self.stream) == 1 {
                ffi::SherpaOnnxDecodeKeywordStream(self.handle, self.stream);
                let found = ffi::SherpaOnnxGetKeywordResult(self.handle, self.stream);
                if found.is_null() {
                    continue;
                }
                let found_one = !(*found).keyword.is_null()
                    && !CStr::from_ptr((*found).keyword).to_bytes().is_empty();
                if found_one && start.is_none() {
                    start = Some(if (*found).count > 0 && !(*found).timestamps.is_null() {
                        // A start before the stream is its first sample
                        let at =
                            Duration::try_from_secs_f32((*found).start_time + *(*found).timestamps)
                                .unwrap_or_default()
                                .as_micros()
                                * u128::from(HEAR_RATE)
                                / 1_000_000;
                        usize::try_from(at).unwrap_or(usize::MAX)
                    } else {
                        self.fed.saturating_sub(samples(UNTIMED_MS, HEAR_RATE))
                    });
                }
                ffi::SherpaOnnxDestroyKeywordResult(found);
            }
        }
        start
    }
}

impl Spot for Spotter {
    fn push(&mut self, samples: &[i16]) -> Option<usize> {
        if self.stream.is_null() {
            return None;
        }
        let audio: Vec<f32> = samples.iter().map(|&s| f32::from(s) / 32768.0).collect();
        let n = i32::try_from(audio.len()).ok()?;
        let rate = i32::try_from(HEAR_RATE).ok()?;
        // SAFETY: `stream` is live, and `audio` holds `n` samples
        unsafe {
            ffi::SherpaOnnxOnlineStreamAcceptWaveform(self.stream, rate, audio.as_ptr(), n);
        }
        self.fed += samples.len();
        let start = self.decode()?;
        let back = self.fed.saturating_sub(start);
        self.reset();
        Some(back)
    }

    /// A stream that the library cannot make leaves the spotter deaf.
    fn reset(&mut self) {
        // SAFETY: `stream`, when not null, is live and then replaced;
        // `handle` is live
        unsafe {
            if !self.stream.is_null() {
                ffi::SherpaOnnxDestroyOnlineStream(self.stream);
            }
            self.stream = ffi::SherpaOnnxCreateKeywordStream(self.handle);
        }
        self.fed = 0;
    }
}

impl Drop for Spotter {
    fn drop(&mut self) {
        // SAFETY: both are live, the stream when not null, and dropped once
        unsafe {
            if !self.stream.is_null() {
                ffi::SherpaOnnxDestroyOnlineStream(self.stream);
            }
            ffi::SherpaOnnxDestroyKeywordSpotter(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// The model and its test wavs, which the flake's check of the helper
    /// names.
    fn model() -> (PathBuf, PathBuf) {
        let var = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
        (
            var("HERDR_MATRIX_KEYWORD_MODEL"),
            var("HERDR_MATRIX_KEYWORD_WAVS"),
        )
    }

    fn wav(path: &Path) -> Vec<i16> {
        hound::WavReader::open(path)
            .unwrap()
            .into_samples::<i16>()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    /// The sample at which `spot` hears its keyword in `audio`, fed in
    /// steps of 10 ms; none when it does not.
    fn heard(spot: &mut impl Spot, audio: &[i16]) -> Option<usize> {
        let mut end = 0;
        for step in audio.chunks(160) {
            end += step.len();
            if let Some(back) = spot.push(step) {
                return Some(end - back);
            }
        }
        None
    }

    #[test]
    fn keyword_is_heard_where_it_starts_and_another_is_not() {
        let (model, wavs) = model();
        // "After early nightfall the yellow lamps would light up here and
        // there": "light up" starts at about 3 s
        let audio = wav(&wavs.join("0.wav"));
        let mut light = Spotter::new(&model, "▁ L IGHT ▁UP", 0.25).unwrap();
        let at = heard(&mut light, &audio).expect("light up is heard");
        assert!((44_800..=51_200).contains(&at), "{at}");
        let mut nora = Spotter::new(&model, "▁HE Y ▁NO RA", 0.25).unwrap();
        assert_eq!(heard(&mut nora, &audio), None);
        assert_eq!(heard(&mut nora, &wav(&wavs.join("1.wav"))), None);
    }

    #[test]
    fn keyword_is_heard_again_after_it_was() {
        let (model, wavs) = model();
        let audio = wav(&wavs.join("0.wav"));
        let mut light = Spotter::new(&model, "▁ L IGHT ▁UP", 0.25).unwrap();
        let first = heard(&mut light, &audio);
        assert_eq!(heard(&mut light, &audio), first);
    }

    #[test]
    fn unknown_token_or_threshold_is_refused_before_the_library_sees_it() {
        let (model, _) = model();
        for (keyword, threshold) in [("▁HE Y ▁NOPE RA", 0.25), ("", 0.25), ("▁HE Y", 1.5)] {
            assert!(
                Spotter::new(&model, keyword, threshold).is_err(),
                "{keyword}"
            );
        }
        assert!(Spotter::new(Path::new("/nonexistent"), "▁HE Y", 0.25).is_err());
    }
}
