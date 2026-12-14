//! Policy-selected PyroWave decoder, created on Kotlin background workers.
use jni::{
    EnvUnowned,
    objects::{JByteArray, JClass, JString},
    sys::{jboolean, jintArray, jlong, jstring},
};
use rat_backend::codec::PyroWave;
use rat_backend::codec::PyroWaveDecoder;
use rat_core::codec::VideoCodecBackend;
use rat_core::codec::VideoDecoder;
use rat_core::config::PyroWaveAcceleration;
use rat_core::protocol::MediaPacket;
use rat_core::protocol::Track;
use rat_core::protocol::VideoFormat;
use std::{
    collections::HashMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicI64, Ordering},
    },
};
static DECODERS: OnceLock<Mutex<HashMap<i64, Arc<Mutex<PyroWaveDecoder>>>>> = OnceLock::new();
static NEXT: AtomicI64 = AtomicI64::new(1);
fn decoders() -> &'static Mutex<HashMap<i64, Arc<Mutex<PyroWaveDecoder>>>> {
    DECODERS.get_or_init(Mutex::default)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_pyroCreate(
    mut env: EnvUnowned,
    _: JClass,
    json: JString,
    acceleration: JString,
) -> jlong {
    env.with_env(|env| -> jni::errors::Result<_> {
        let mut execute = || {
            let result = catch_unwind(AssertUnwindSafe(|| -> Result<i64, String> {
                let json: String = json.mutf8_chars(env).map_err(|e| e.to_string())?.into();
                let format: VideoFormat = serde_json::from_str(&json).map_err(|e| e.to_string())?;
                let acceleration: String = acceleration
                    .mutf8_chars(env)
                    .map_err(|e| e.to_string())?
                    .into();
                let policy: PyroWaveAcceleration =
                    serde_json::from_value(serde_json::Value::String(acceleration))
                        .map_err(|e| e.to_string())?;
                let backend = futures_lite::future::block_on(
                    PyroWave::builder().acceleration(policy).build(),
                )
                .map_err(|e| e.to_string())?;
                let decoder = backend.create_decoder(format).map_err(|e| e.to_string())?;
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                decoders()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id, Arc::new(Mutex::new(decoder)));
                Ok(id)
            }));
            match result {
                Ok(Ok(id)) => id,
                _ => {
                    let _ = env.throw_new(
                        jni::jni_str!("java/lang/IllegalStateException"),
                        jni::jni_str!("PyroWave decoder initialization failed"),
                    );
                    0
                }
            }
        };
        Ok(execute())
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_pyroDecode(
    mut env: EnvUnowned,
    _: JClass,
    id: jlong,
    data: JByteArray,
    timestamp: jlong,
) -> jintArray {
    env.with_env(|env| {
        let packet = env
            .convert_byte_array(data)
            .map(|data| MediaPacket {
                track: Track::Video,
                timestamp_us: timestamp as u64,
                keyframe: true,
                data: data.into(),
            })
            .map_err(|e| e.to_string());
        decode_java(env, id, packet)
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_pyroDecodePacket(
    mut env: EnvUnowned,
    _: JClass,
    id: jlong,
    token: jlong,
) -> jintArray {
    env.with_env(|env| {
        decode_java(
            env,
            id,
            crate::native_frames::take(token).map_err(|e| e.to_string()),
        )
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}
fn decode_java(
    env: &mut jni::Env<'_>,
    id: i64,
    packet: Result<MediaPacket, String>,
) -> jni::errors::Result<jintArray> {
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<jintArray, String> {
        let packet = packet?;
        let decoder = decoders()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned()
            .ok_or("PyroWave decoder missing")?;
        let pixels = decode_packet_pixels(
            &mut *decoder.lock().unwrap_or_else(|e| e.into_inner()),
            packet,
        )?;
        let output = env.new_int_array(pixels.len()).map_err(|e| e.to_string())?;
        output
            .set_region(env, 0, &pixels)
            .map_err(|e| e.to_string())?;
        Ok(output.into_raw())
    }));
    match result {
        Ok(Ok(array)) => Ok(array),
        _ => {
            env.throw_new(
                jni::jni_str!("java/lang/IllegalStateException"),
                jni::jni_str!("Invalid or undecodable PyroWave frame"),
            )?;
            Ok(std::ptr::null_mut())
        }
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_pyroDestroy(
    _: EnvUnowned,
    _: JClass,
    id: jlong,
) {
    let removed = decoders()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
    drop(removed);
}

#[cfg(test)]
fn decode_pixels(
    decoder: &mut impl VideoDecoder,
    data: Vec<u8>,
    timestamp: i64,
) -> Result<Vec<i32>, String> {
    decode_packet_pixels(
        decoder,
        MediaPacket {
            track: Track::Video,
            timestamp_us: timestamp as u64,
            keyframe: true,
            data: data.into(),
        },
    )
}
fn decode_packet_pixels(
    decoder: &mut impl VideoDecoder,
    packet: MediaPacket,
) -> Result<Vec<i32>, String> {
    let frames = decoder.decode(&packet).map_err(|e| e.to_string())?;
    let frame = frames.first().ok_or("PyroWave frame missing")?;
    let pixels: Vec<i32> = frame
        .rgb24
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| {
            (0xff000000u32 | u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2])) as i32
        })
        .collect();
    Ok(pixels)
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_pyroIsHardware(
    _: EnvUnowned,
    _: JClass,
    id: jlong,
) -> jboolean {
    let decoder = decoders()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .cloned();
    decoder.is_some_and(|decoder| {
        decoder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_hardware()
    })
}

fn decoder_backend(decoder: &PyroWaveDecoder) -> String {
    match decoder.adapter_info() {
        Some(info) => format!("GPU · {:?}", info.backend),
        None => "CPU · 软件后端".into(),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_moe_rosmontis_hamster_NativeBridge_pyroBackend(
    mut env: EnvUnowned,
    _: JClass,
    id: jlong,
) -> jstring {
    env.with_env(|env| -> jni::errors::Result<_> {
        let decoder = decoders()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned()
            .ok_or(jni::errors::Error::NullPtr("PyroWave decoder missing"))?;
        env.new_string(decoder_backend(
            &decoder.lock().unwrap_or_else(|e| e.into_inner()),
        ))
        .map(JString::into_raw)
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rat_backend::codec::EmberWaveCpuEncoder;
    use rat_core::codec::RawVideoFrame;
    use rat_core::codec::VideoEncoder;
    use rat_core::config::VideoCodec;
    #[test]
    fn pyro_frames_decode_to_android_argb_and_recover_after_invalid_frame() {
        roundtrip(false);
    }
    #[test]
    fn automatic_backend_decodes_cpu_encoded_frames() {
        roundtrip(true);
    }
    fn roundtrip(automatic: bool) {
        let format = VideoFormat {
            codec: VideoCodec::PyroWave,
            width: 32,
            height: 32,
            fps: 60,
            bitrate_kbps: 100_000,
        };
        let mut encoder = EmberWaveCpuEncoder::new(format.clone()).unwrap();
        if automatic {
            let backend = futures_lite::future::block_on(PyroWave::new()).unwrap();
            let mut decoder = backend.create_decoder(format).unwrap();
            eprintln!(
                "PyroWave test backend: {}",
                if decoder.is_hardware() { "GPU" } else { "CPU" }
            );
            assert_eq!(decoder.adapter_info().is_some(), decoder.is_hardware());
            let summary = decoder_backend(&decoder);
            assert!(summary.starts_with(if decoder.is_hardware() {
                "GPU · "
            } else {
                "CPU · "
            }));
            check_pixels(&mut encoder, &mut decoder);
        } else {
            let mut decoder = rat_backend::codec::EmberWaveCpuDecoder::new(format).unwrap();
            check_pixels(&mut encoder, &mut decoder);
        }
    }
    fn check_pixels(encoder: &mut impl VideoEncoder, decoder: &mut impl VideoDecoder) {
        let rgb = [200, 100, 50].repeat(32 * 32);
        let packets = encoder
            .encode(RawVideoFrame {
                timestamp_us: 1,
                rgb24: &rgb,
            })
            .unwrap();
        let data = packets[0].data.to_vec();
        let pixels = decode_pixels(decoder, data.clone(), 1).unwrap();
        assert_eq!(pixels.len(), 32 * 32);
        let pixel = pixels[0] as u32;
        assert_eq!(pixel >> 24, 255);
        for (actual, expected) in [
            ((pixel >> 16) & 255, 200),
            ((pixel >> 8) & 255, 100),
            (pixel & 255, 50),
        ] {
            assert!(
                (actual as i32 - expected).abs() < 35,
                "unexpected decoded color {pixel:x}"
            );
        }
        assert!(decode_pixels(decoder, data[..4].to_vec(), 2).is_err());
        assert!(decode_pixels(decoder, data, 3).is_ok());
        let token = crate::native_frames::retain(90_001, &packets[0]).unwrap();
        let packet = crate::native_frames::take(token).unwrap();
        assert_eq!(packet.data.as_ptr(), packets[0].data.as_ptr());
        assert_eq!(decode_packet_pixels(decoder, packet).unwrap(), pixels);
        assert!(crate::native_frames::take(token).is_err());
        crate::native_frames::release(token);
    }
}
