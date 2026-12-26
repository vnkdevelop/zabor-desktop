use crate::stream_bridge::StreamBridge;
use crate::stream_contract::{CaptureAction, Context, Error, Interest, InterestReceipt, Quality};
use crate::stream_picker::{CaptureSource, StreamPicker};
use zabor_native::voice::{StreamCompletion, StreamOperation};

pub fn capture_operation(picker: &StreamPicker, action: &CaptureAction) -> Result<StreamOperation, Error> {
    match action {
        CaptureAction::Stop { .. } => Ok(StreamOperation::Stop),
        CaptureAction::Start { context, source, quality, include_audio, allow_remote_control } => {
            if *include_audio && !picker.permits_capture_audio() { return Err(Error::Invalid); }
            match picker.resolve(context, source)? {
                CaptureSource::Camera(_) if *allow_remote_control => Err(Error::ControlUnsupported),
                CaptureSource::Camera(device) if matches!(quality, Quality::Camera) && !include_audio => Ok(StreamOperation::Camera { device }),
                CaptureSource::Desktop(source) if !matches!(quality, Quality::Camera) => Ok(StreamOperation::Desktop {
                    source, quality: match quality { Quality::Low => "low", Quality::Medium => "medium", Quality::High => "high", Quality::Camera => return Err(Error::Invalid) }.into(),
                    include_audio: *include_audio, allow_control: *allow_remote_control,
                }),
                _ => Err(Error::Invalid),
            }
        }
    }
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureReceipt {
    pub context: Context,
    pub kind: &'static str,
    pub sharing: bool,
    pub cleanup_complete: bool,
}

pub async fn capture(bridge: &StreamBridge, picker: &StreamPicker, action: &CaptureAction) -> Result<CaptureReceipt, Error> {
    bridge.snapshot(action.context())?;
    if matches!(action, CaptureAction::Start { .. }) { picker.pause(action.context()).await?; }
    let operation = capture_operation(picker, action)?;
    finish(bridge, action, operation).await
}

pub async fn stop(bridge: &StreamBridge, context: &Context) -> Result<CaptureReceipt, Error> {
    finish(bridge, &CaptureAction::Stop { context: context.clone() }, StreamOperation::Stop).await
}

async fn finish(bridge: &StreamBridge, action: &CaptureAction, operation: StreamOperation) -> Result<CaptureReceipt, Error> {
    let result = bridge.stream_operation(action.context(), operation).await?;
    bridge.snapshot(action.context())?;
    match (action, result.completion) {
        (CaptureAction::Start { .. }, StreamCompletion::Started) if result.sharing && !result.cleanup_complete => Ok(CaptureReceipt { context: action.context().clone(), kind: "started", sharing: true, cleanup_complete: false }),
        (CaptureAction::Stop { .. }, StreamCompletion::Stopped) if !result.sharing && result.cleanup_complete => Ok(CaptureReceipt { context: action.context().clone(), kind: "stopped", sharing: false, cleanup_complete: true }),
        _ => Err(Error::Unavailable),
    }
}

pub async fn interest(bridge: &StreamBridge, interest: Interest) -> Result<InterestReceipt, Error> {
    bridge.interest_operation(interest).await
}
