mod recorder;
mod utils;

use std::cmp::min;
use std::error::Error;
use std::io;
use std::io::Write;
use std::time::Duration;
use alfred_core::{AlfredModule, ModuleDetailsBuilder};
use alfred_core::config::Config;
use alfred_core::log::debug;
use alfred_core::tokio;
use alfred_core::message::{Message, MessageType};
use uuid::Uuid;
use crate::recorder::{Recorder, SAMPLE_RATE};
use crate::utils::{f64_to_i64_unchecked, i64_to_f64_unchecked, usize_to_f64_unchecked};

const MODULE_NAME: &str = "mic";
const INPUT_TOPIC: &str = "mic";
const USER_RECORD_DATA_EVENT: &str = "user_recorded";
const USER_START_RECORDING_EVENT: &str = "user_start_recording";
const USER_STOP_RECORDING_EVENT: &str = "user_stop_recording";
const FRAME_LENGTH: usize = 512;
const LEVEL_BAR_WIDTH: usize = 78;

struct LevelIndicator {
    max_level: f64,
    threshold: Option<f64>
}

#[allow(clippy::print_stdout)]
#[allow(clippy::unused_self)]
impl LevelIndicator {
    fn new(max_level: f64, threshold: Option<f64>) -> Self {
        print!("|");
        Self { max_level, threshold }
    }
    fn close(self) {
        println!();
    }

    fn show(&self, level: f64, label: f64) -> Result<(), Box<dyn Error>> {
        print!("\r\0|");
        let level_str = self.render(level)?;
        print!("{level_str}| {label}                     ");
        io::stdout().flush()?;
        Ok(())
    }

    /// The bar for `level`, always `LEVEL_BAR_WIDTH` chars long: values out of scale are shown at its end.
    fn render(&self, level: f64) -> Result<String, Box<dyn Error>> {
        let asterisks = self.position(level)?;
        let mut bar = "*".repeat(asterisks) + " ".repeat(LEVEL_BAR_WIDTH - asterisks).as_str();
        if let Some(threshold) = self.threshold {
            let threshold_pos = min(self.position(threshold)? + 1, LEVEL_BAR_WIDTH - 1);
            bar.replace_range(threshold_pos..=threshold_pos, "O");
        }
        Ok(bar)
    }

    /// Converts a level to a number of chars of the bar, at most `LEVEL_BAR_WIDTH`.
    fn position(&self, level: f64) -> Result<usize, Box<dyn Error>> {
        let position = f64_to_i64_unchecked(level / self.max_level * usize_to_f64_unchecked(LEVEL_BAR_WIDTH));
        Ok(min(usize::try_from(position)?, LEVEL_BAR_WIDTH))
    }
}

fn frame_to_bytes(frame: &[i16]) -> Vec<u8> {
    frame.iter().flat_map(|sample| sample.to_le_bytes()).collect()
}

fn get_frame_avg(frame: &[i16]) -> f64 {
    let frame_sum = frame.iter()
        .map(|v| i64::from(v.unsigned_abs()))
        .sum::<i64>();
    i64_to_f64_unchecked(frame_sum) / usize_to_f64_unchecked(frame.len())
}

fn get_threshold(device_name: &str, noise_multiplier: f64) -> Result<f64, Box<dyn Error>> {
    debug!("Initializing recorder...");
    let recorder = Recorder::new(Some(device_name), FRAME_LENGTH)?;
    let level_indicator = LevelIndicator::new(1000.0, None);
    recorder.start()?;
    let mut counter = 0;
    let mut mean_vec: Vec<f64> = Vec::new();
    while counter < 100 {
        let frame = recorder.read()?;
        let mean = get_frame_avg(&frame);
        counter += 1;
        mean_vec.push(mean);
        level_indicator.show(mean, mean)?;
    }
    level_indicator.close();
    recorder.stop()?;
    Ok(mean_vec.iter().sum::<f64>() / (usize_to_f64_unchecked(mean_vec.len())) * noise_multiplier)
}


async fn record(module: &AlfredModule, device_name: &str, dir: &str, threshold: f64, silent_limit: i64) -> Result<String, Box<dyn Error>> {
    let id = Uuid::new_v4();
    let path = format!("{dir}/{id}.wav");
    let path = path.as_str();

    debug!("Initializing recorder...");
    let recorder = Recorder::new(Some(device_name), FRAME_LENGTH)?;

    debug!("Start recording...");
    recorder.start()?;

    let mut audio_data = Vec::new();
    let mut is_recording = true;
    let mut is_silent = -1;
    let mut sequence: u32 = 0;
    let mut stream_id = String::new();
    let level_indicator = LevelIndicator::new(1000.0, Some(threshold));
    while is_recording {
        let frame = recorder.read()?;
        let mean = get_frame_avg(&frame);
        if mean > threshold {
            is_silent = 0;
        } else if is_silent >= 0 {
            is_silent += 1;
            is_recording = is_silent < silent_limit;
        }
        let chunk = Message { payload: frame_to_bytes(&frame).into(), message_type: MessageType::StreamAudio, sequence, stream_id, is_final: false, ..Message::default() };
        stream_id = module.send_event_stream(MODULE_NAME, USER_RECORD_DATA_EVENT, chunk).await?;
        sequence += 1;
        audio_data.extend_from_slice(&frame);
        level_indicator.show(mean, mean)?;
    }
    if !stream_id.is_empty() {
        let chunk = Message { message_type: MessageType::StreamAudio, sequence, stream_id, is_final: true, ..Message::default() };
        module.send_event_stream(MODULE_NAME, USER_RECORD_DATA_EVENT, chunk).await?;
    }
    level_indicator.close();

    debug!("Stop recording...");
    recorder.stop()?;

    debug!("Dumping audio to file...");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)?;
    for sample in audio_data {
        writer.write_sample(sample)?;
    }
    Ok(path.to_string())
}

/// Connects the module without a persistent session: a request to record is meaningful only when it is sent, so the
/// broker must not keep the ones published while the module is offline.
async fn get_module() -> Result<AlfredModule, Box<dyn Error>> {
    let mut config = Config::read(Some(MODULE_NAME));
    config.alfred.session_expiry_secs = 0;
    let details = ModuleDetailsBuilder::new()
        .module_name(MODULE_NAME)
        .version(env!("CARGO_PKG_VERSION"))
        .config(Some(config))
        .build();
    Ok(AlfredModule::new_with_details(details).await?)
}

/// Discards the requests received while recording: they would start another recording right after this one.
async fn discard_pending_requests(module: &AlfredModule) -> Result<(), Box<dyn Error>> {
    while let Ok(received) = tokio::time::timeout(Duration::ZERO, module.receive()).await {
        let (_, message) = received?;
        debug!("Discarding the request {}: already recording", message.id);
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    env_logger::init();
    let mut module = get_module().await?;
    let device_name = module.config.get_module_value("device").unwrap_or_else(|| "default".to_string());
    let silent_limit = module.config.get_module_value("silent_limit")
        .map_or(50, |s| s.parse::<i64>().expect("Failed to parse silent_limit as i32"));
    let noise_multiplier = module.config.get_module_value("noise_multiplier")
        .map_or(2.0, |s| s.parse::<f64>().expect("Failed to parse silent_limit as i32"));
    debug!("Devices: {:?}", Recorder::available_devices()?);
    let threshold = get_threshold(device_name.as_str(), noise_multiplier)?;
    debug!("Threshold: {threshold:?}");
    module.listen(INPUT_TOPIC).await?;
    let tmp_dir = module.config.alfred.tmp_dir.clone();
    loop {
        let (_, message) = module.receive().await?;
        module.send_event(MODULE_NAME, USER_START_RECORDING_EVENT, &Message::default()).await?;
        let audio_file = record(&module, device_name.as_str(), tmp_dir.as_str(), threshold, silent_limit).await?;
        // before notifying the end: from then on a new request is legitimate
        discard_pending_requests(&module).await?;
        let event_message = Message { payload: audio_file.clone().into(), message_type: MessageType::Audio, ..Message::default() };
        module.send_event(MODULE_NAME, USER_STOP_RECORDING_EVENT, &event_message).await?;
        // the reply is optional: the audio is also available through the events
        if !message.response_topics.is_empty() {
            let (topic, reply) = message.reply(audio_file, MessageType::Audio)?;
            module.send(&topic, &reply).await?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn average_of_saturated_samples() {
        assert!((get_frame_avg(&[i16::MIN; 4]) - 32_768.0).abs() < f64::EPSILON);
        assert!((get_frame_avg(&[-10, 10, 20, 0]) - 10.0).abs() < f64::EPSILON);
    }

    fn render(level: f64, threshold: Option<f64>) -> String {
        LevelIndicator { max_level: 1000.0, threshold }.render(level).expect("Unable to render the bar")
    }

    #[test]
    fn shows_level_and_threshold() {
        let bar = render(500.0, Some(750.0));
        assert_eq!(bar.len(), LEVEL_BAR_WIDTH);
        assert_eq!(bar.matches('*').count(), 39);
        assert_eq!(bar.find('O'), Some(59));
    }

    #[test]
    fn threshold_out_of_scale_is_at_the_end_of_the_bar() {
        for threshold in [980.0, 1000.0, 1100.0, 100_000.0] {
            let bar = render(0.0, Some(threshold));
            assert_eq!(bar.len(), LEVEL_BAR_WIDTH);
            assert_eq!(bar.find('O'), Some(LEVEL_BAR_WIDTH - 1), "threshold {threshold}");
        }
    }

    #[test]
    fn level_out_of_scale_fills_the_bar() {
        assert_eq!(render(5000.0, None), "*".repeat(LEVEL_BAR_WIDTH));
    }
}
