//! Microphone capture through cpal (WASAPI on Windows), behind
//! [`openwispr_core::Recorder`].
//!
//! `cpal::Stream` is `!Send` on some platforms, so a dedicated capture thread
//! opens, owns and drops it. cpal's data and error callbacks forward to that
//! thread through a [`std::sync::mpsc`] channel. The thread collects the
//! interleaved samples, reports the input level at about 20 Hz and hands the
//! buffer back on stop. [`Recorder::stop`] then converts it to 16 kHz mono with
//! [`openwispr_core::audio_dsp`]. Audio stays in memory and is never written to disk.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample};
use openwispr_core::audio_dsp::{downmix_to_mono, resample_to_16k};
use openwispr_core::{AudioClip, AudioError, Recorder};

/// Interval between level reports (20 Hz).
pub const LEVEL_INTERVAL: Duration = Duration::from_millis(50);
/// How long cpal may take to open the stream. Not every backend honors it.
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);

/// Receives the RMS level (linear, `0.0..=1.0`) of the audio captured since
/// the previous report. Called on the capture thread, so it must be cheap and
/// must not call back into the recorder (stop/cancel wait for that thread).
pub type LevelCallback = Arc<dyn Fn(f32) + Send + Sync>;
/// Receives a fatal stream error, e.g. an unplugged microphone. The recording
/// has already been cancelled when it runs; the next [`Recorder::stop`]
/// returns the same error. Runs on its own short-lived thread, so it may lock
/// and cancel the recorder.
pub type ErrorCallback = Arc<dyn Fn(AudioError) + Send + Sync>;

/// Messages to the capture thread, from cpal's callbacks and from the recorder.
enum Msg {
    Samples(Vec<f32>),
    StreamError(cpal::Error),
    Stop,
    Cancel,
}

/// Layout of the interleaved samples the opened stream delivers.
#[derive(Debug, Clone, Copy)]
struct Format {
    channels: u16,
    sample_rate: u32,
}

/// One running recording: the capture thread and the way to talk to it.
struct Session {
    tx: Sender<Msg>,
    format: Format,
    handle: JoinHandle<Result<Vec<f32>, AudioError>>,
}

impl Session {
    /// Sends `msg` (stop or cancel), waits for the thread and returns the samples it kept.
    fn finish(self, msg: Msg) -> Result<(Vec<f32>, Format), AudioError> {
        // Sending fails only when the thread already ended on a stream error;
        // joining returns that error.
        let _ = self.tx.send(msg);
        let samples = self
            .handle
            .join()
            .map_err(|_| AudioError::Stream("the capture thread panicked".into()))??;
        Ok((samples, self.format))
    }
}

/// cpal-backed [`Recorder`]. Uses the device whose name matches the
/// `audio.inputDevice` setting, or the system default input when unset.
#[derive(Default)]
pub struct CpalRecorder {
    device: Option<String>,
    on_level: Option<LevelCallback>,
    on_error: Option<ErrorCallback>,
    session: Option<Session>,
}

impl CpalRecorder {
    /// `device` is a name from [`list_input_devices`]; `None` uses the default input.
    pub fn new(device: Option<String>) -> Self {
        Self {
            device,
            on_level: None,
            on_error: None,
            session: None,
        }
    }

    /// Reports the input level at about 20 Hz while recording.
    pub fn with_level_callback(mut self, callback: impl Fn(f32) + Send + Sync + 'static) -> Self {
        self.on_level = Some(Arc::new(callback));
        self
    }

    /// Reports stream failures (unplugged device, revoked access) while recording.
    pub fn with_error_callback(
        mut self,
        callback: impl Fn(AudioError) + Send + Sync + 'static,
    ) -> Self {
        self.on_error = Some(Arc::new(callback));
        self
    }

    /// Changes the input device. Takes effect at the next [`Recorder::start`].
    pub fn set_device(&mut self, device: Option<String>) {
        self.device = device;
    }

    /// True while a recording is running (not yet stopped, cancelled or failed).
    pub fn is_recording(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| !session.handle.is_finished())
    }
}

impl Recorder for CpalRecorder {
    fn start(&mut self) -> Result<(), AudioError> {
        if let Some(session) = self.session.take() {
            if !session.handle.is_finished() {
                self.session = Some(session);
                return Err(AudioError::AlreadyRecording);
            }
            // The previous recording ended on a stream error that the error
            // callback already reported. Reap its thread.
            let _ = session.finish(Msg::Cancel);
        }
        self.session = Some(spawn_capture(
            self.device.clone(),
            self.on_level.clone(),
            self.on_error.clone(),
        )?);
        Ok(())
    }

    fn stop(&mut self) -> Result<AudioClip, AudioError> {
        let session = self.session.take().ok_or(AudioError::NotRecording)?;
        let (samples, format) = session.finish(Msg::Stop)?;
        to_clip(&samples, format.channels, format.sample_rate)
    }

    fn cancel(&mut self) {
        if let Some(session) = self.session.take() {
            let _ = session.finish(Msg::Cancel);
        }
    }
}

impl Drop for CpalRecorder {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Names of the available input devices, as stored in the `audio.inputDevice`
/// setting. Devices that can't report a name are skipped.
pub fn list_input_devices() -> Result<Vec<String>, AudioError> {
    let host = cpal::default_host();
    let devices = host.input_devices().map_err(|err| open_error(&err))?;
    Ok(devices.filter_map(|device| device_name(&device)).collect())
}

fn device_name(device: &cpal::Device) -> Option<String> {
    device
        .description()
        .ok()
        .map(|description| description.name().to_owned())
}

fn find_device(host: &cpal::Host, name: Option<&str>) -> Result<cpal::Device, AudioError> {
    match name.filter(|name| !name.is_empty()) {
        None => host.default_input_device().ok_or(AudioError::NoDevice),
        Some(name) => host
            .input_devices()
            .map_err(|err| open_error(&err))?
            .find(|device| device_name(device).as_deref() == Some(name))
            .ok_or_else(|| AudioError::DeviceNotFound(name.to_owned())),
    }
}

/// Starts the capture thread and waits until the stream is playing.
fn spawn_capture(
    device: Option<String>,
    on_level: Option<LevelCallback>,
    on_error: Option<ErrorCallback>,
) -> Result<Session, AudioError> {
    let (tx, rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let stream_tx = tx.clone();

    let handle = thread::Builder::new()
        .name("openwispr-capture".into())
        .spawn(move || {
            let stream = match open_stream(device.as_deref(), stream_tx) {
                Ok((stream, format)) => {
                    let _ = ready_tx.send(Ok(format));
                    stream
                }
                Err(err) => {
                    let _ = ready_tx.send(Err(err.clone()));
                    return Err(err);
                }
            };
            capture_loop(stream, &rx, on_level.as_deref(), on_error)
        })
        .map_err(|err| AudioError::Stream(err.to_string()))?;

    match ready_rx.recv() {
        Ok(Ok(format)) => Ok(Session { tx, format, handle }),
        Ok(Err(err)) => {
            let _ = handle.join();
            Err(err)
        }
        Err(_) => {
            let _ = handle.join();
            Err(AudioError::Stream(
                "the capture thread exited unexpectedly".into(),
            ))
        }
    }
}

/// Opens and starts an input stream with the device's default config. Runs on
/// the capture thread, which then owns the returned stream.
fn open_stream(
    device_name: Option<&str>,
    tx: Sender<Msg>,
) -> Result<(cpal::Stream, Format), AudioError> {
    let host = cpal::default_host();
    let device = find_device(&host, device_name)?;
    let supported = device
        .default_input_config()
        .map_err(|err| open_error(&err))?;
    let format = Format {
        channels: supported.channels(),
        sample_rate: supported.sample_rate(),
    };
    let config = supported.config();

    let stream = match supported.sample_format() {
        SampleFormat::F32 => build_stream::<f32>(&device, config, tx),
        SampleFormat::I16 => build_stream::<i16>(&device, config, tx),
        SampleFormat::U16 => build_stream::<u16>(&device, config, tx),
        other => {
            return Err(AudioError::Stream(format!(
                "unsupported sample format {other}"
            )))
        }
    }
    .map_err(|err| open_error(&err))?;

    stream.play().map_err(|err| open_error(&err))?;
    Ok((stream, format))
}

/// Builds an input stream whose callbacks convert every buffer to `f32` and
/// forward it, or the error, to the capture thread.
fn build_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    tx: Sender<Msg>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let err_tx = tx.clone();
    device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            let chunk = data.iter().map(|&s| s.to_sample::<f32>()).collect();
            // Fails only after the capture thread has finished; the data is not needed then.
            let _ = tx.send(Msg::Samples(chunk));
        },
        move |err| {
            let _ = err_tx.send(Msg::StreamError(err));
        },
        Some(OPEN_TIMEOUT),
    )
}

/// Runs on the capture thread until stop, cancel or a fatal stream error.
/// Dropping `stream` on return stops capture.
fn capture_loop(
    stream: cpal::Stream,
    rx: &Receiver<Msg>,
    on_level: Option<&(dyn Fn(f32) + Send + Sync)>,
    on_error: Option<ErrorCallback>,
) -> Result<Vec<f32>, AudioError> {
    let mut samples = Vec::new();
    let mut meter = LevelMeter::default();
    let mut next_level = Instant::now() + LEVEL_INTERVAL;

    loop {
        match rx.recv_timeout(next_level.saturating_duration_since(Instant::now())) {
            Ok(Msg::Samples(chunk)) => {
                meter.add(&chunk);
                samples.extend_from_slice(&chunk);
            }
            Ok(Msg::StreamError(err)) => match stream_error(&err) {
                None => tracing::debug!(error = %err, "recoverable microphone stream error"),
                Some(fatal) => {
                    drop(stream);
                    tracing::warn!(error = %err, "microphone stream failed, recording cancelled");
                    if let Some(callback) = on_error {
                        // Not on this thread: a handler that locks the recorder
                        // while stop() holds the lock and joins us would deadlock.
                        let err = fatal.clone();
                        let _ = thread::Builder::new()
                            .name("openwispr-capture-error".into())
                            .spawn(move || callback(err));
                    }
                    return Err(fatal);
                }
            },
            Ok(Msg::Stop) => {
                drop(stream);
                // Keep what the data callback queued before the stream closed.
                while let Ok(msg) = rx.try_recv() {
                    if let Msg::Samples(chunk) = msg {
                        samples.extend_from_slice(&chunk);
                    }
                }
                return Ok(samples);
            }
            Ok(Msg::Cancel) => return Ok(Vec::new()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(AudioError::Stream("the recorder went away".into()))
            }
        }

        let now = Instant::now();
        if now >= next_level {
            let level = meter.take();
            if let Some(callback) = on_level {
                callback(level);
            }
            next_level = now + LEVEL_INTERVAL;
        }
    }
}

/// RMS over the samples seen since the last [`take`](Self::take).
#[derive(Debug, Default)]
struct LevelMeter {
    sum_sq: f64,
    count: usize,
}

impl LevelMeter {
    fn add(&mut self, samples: &[f32]) {
        self.sum_sq += samples
            .iter()
            .map(|&s| f64::from(s) * f64::from(s))
            .sum::<f64>();
        self.count += samples.len();
    }

    fn take(&mut self) -> f32 {
        let level = if self.count == 0 {
            0.0
        } else {
            (self.sum_sq / self.count as f64).sqrt() as f32
        };
        *self = Self::default();
        level.min(1.0)
    }
}

/// Converts the captured interleaved buffer to a 16 kHz mono clip.
///
/// An empty or all-zero buffer is [`AudioError::DeviceBusy`]: a working
/// microphone always has a noise floor, while Windows delivers exact digital
/// silence when microphone access is off or another app holds the device.
fn to_clip(interleaved: &[f32], channels: u16, sample_rate: u32) -> Result<AudioClip, AudioError> {
    if interleaved.iter().all(|&s| s == 0.0) {
        return Err(AudioError::DeviceBusy);
    }
    let mono = downmix_to_mono(interleaved, usize::from(channels));
    Ok(AudioClip::new(resample_to_16k(&mono, sample_rate)?))
}

/// Maps an error from enumerating devices or opening the stream.
fn open_error(err: &cpal::Error) -> AudioError {
    match err.kind() {
        ErrorKind::PermissionDenied => AudioError::PermissionDenied,
        ErrorKind::DeviceBusy => AudioError::DeviceBusy,
        ErrorKind::DeviceNotAvailable | ErrorKind::HostUnavailable => AudioError::NoDevice,
        _ => AudioError::Stream(err.to_string()),
    }
}

/// Maps an error reported while recording. `None` means capture continues:
/// the stream was rerouted to a new default device, or it only glitched.
fn stream_error(err: &cpal::Error) -> Option<AudioError> {
    match err.kind() {
        ErrorKind::DeviceChanged | ErrorKind::Xrun | ErrorKind::RealtimeDenied => None,
        ErrorKind::DeviceNotAvailable
        | ErrorKind::StreamInvalidated
        | ErrorKind::HostUnavailable => Some(AudioError::Disconnected),
        ErrorKind::PermissionDenied => Some(AudioError::PermissionDenied),
        ErrorKind::DeviceBusy => Some(AudioError::DeviceBusy),
        _ => Some(AudioError::Stream(err.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_or_empty_capture_is_reported() {
        assert_eq!(to_clip(&[], 1, 48_000), Err(AudioError::DeviceBusy));
        assert_eq!(
            to_clip(&[0.0; 9_600], 2, 48_000),
            Err(AudioError::DeviceBusy)
        );
        assert!(AudioError::DeviceBusy
            .to_string()
            .contains("ms-settings:privacy-microphone"));
    }

    #[test]
    fn stereo_48k_becomes_mono_16k() {
        let interleaved: Vec<f32> = (0..48_000)
            .flat_map(|n| {
                let s = 0.25 * (n as f32 * 0.05).sin();
                [s, s]
            })
            .collect();
        let clip = to_clip(&interleaved, 2, 48_000).unwrap();
        assert_eq!(clip.sample_rate, openwispr_core::SAMPLE_RATE);
        assert!(clip.samples.len().abs_diff(16_000) <= 1);
    }

    #[test]
    fn unplugged_device_cancels_but_glitches_do_not() {
        let err = |kind: ErrorKind| cpal::Error::from(kind);
        assert_eq!(
            stream_error(&err(ErrorKind::DeviceNotAvailable)),
            Some(AudioError::Disconnected)
        );
        assert_eq!(
            stream_error(&err(ErrorKind::StreamInvalidated)),
            Some(AudioError::Disconnected)
        );
        assert_eq!(stream_error(&err(ErrorKind::Xrun)), None);
        assert_eq!(stream_error(&err(ErrorKind::DeviceChanged)), None);
    }

    #[test]
    fn open_errors_map_to_actionable_messages() {
        let err = |kind: ErrorKind| cpal::Error::from(kind);
        assert_eq!(
            open_error(&err(ErrorKind::PermissionDenied)),
            AudioError::PermissionDenied
        );
        assert_eq!(
            open_error(&err(ErrorKind::DeviceNotAvailable)),
            AudioError::NoDevice
        );
        assert!(AudioError::NoDevice
            .to_string()
            .contains("ms-settings:privacy-microphone"));
    }

    #[test]
    fn level_meter_reports_rms_and_resets() {
        let mut meter = LevelMeter::default();
        assert_eq!(meter.take(), 0.0);
        meter.add(&[0.5, -0.5, 0.5, -0.5]);
        assert!((meter.take() - 0.5).abs() < 1e-6);
        assert_eq!(meter.take(), 0.0);
    }

    #[test]
    fn stop_without_start_is_an_error() {
        let mut recorder = CpalRecorder::new(None);
        assert!(!recorder.is_recording());
        assert_eq!(recorder.stop(), Err(AudioError::NotRecording));
        recorder.cancel();
    }
}
