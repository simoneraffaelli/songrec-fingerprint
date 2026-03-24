use jni::objects::{JClass, JFloatArray, JString};
use jni::sys::{jint, jstring, JNI_VERSION_1_6};
use jni::{JNIEnv, JavaVM, NativeMethod};

use crate::fingerprinting::algorithm::SignatureGenerator;
use crate::fingerprinting::communication::recognize_song_from_signature;

/// Change this to match the fully-qualified class in your app.
/// Use '/' as separator (JNI internal format).
const CLASS_PATH: &str = "ooo/simone/shazam/core/SongRecFingerprint";

/// Called automatically when the library is loaded via `System.loadLibrary`.
/// Registers native methods so the Kotlin class can live in any package —
/// just update CLASS_PATH above.
#[no_mangle]
pub extern "system" fn JNI_OnLoad(vm: JavaVM, _reserved: *mut std::ffi::c_void) -> jint {
    let mut env = vm.get_env().expect("Failed to get JNI env");

    let class = env.find_class(CLASS_PATH)
        .unwrap_or_else(|_| panic!("Failed to find class {}", CLASS_PATH));

    let methods: [NativeMethod; 3] = [
        NativeMethod {
            name: "generateFingerprint".into(),
            sig: "([F)Ljava/lang/String;".into(),
            fn_ptr: native_generate_fingerprint as *mut std::ffi::c_void,
        },
        NativeMethod {
            name: "recognizeSong".into(),
            sig: "([F)Ljava/lang/String;".into(),
            fn_ptr: native_recognize_song as *mut std::ffi::c_void,
        },
        NativeMethod {
            name: "recognizeFromSignature".into(),
            sig: "(Ljava/lang/String;)Ljava/lang/String;".into(),
            fn_ptr: native_recognize_from_signature as *mut std::ffi::c_void,
        },
    ];

    env.register_native_methods(class, &methods)
        .expect("Failed to register native methods");

    JNI_VERSION_1_6
}

extern "system" fn native_generate_fingerprint(
    env: JNIEnv,
    _class: JClass,
    samples: JFloatArray,
) -> jstring {
    let result = (|| -> Result<String, String> {
        let len = env
            .get_array_length(&samples)
            .map_err(|e| format!("Failed to get array length: {}", e))?
            as usize;

        let mut buf = vec![0.0f32; len];
        env.get_float_array_region(&samples, 0, &mut buf)
            .map_err(|e| format!("Failed to read float array: {}", e))?;

        let signature = SignatureGenerator::make_signature_from_buffer(&buf);
        let uri = signature
            .encode_to_uri()
            .map_err(|e| format!("Failed to encode signature: {}", e))?;

        Ok(uri)
    })();

    let output = match result {
        Ok(uri) => uri,
        Err(e) => format!("ERROR: {}", e),
    };

    env.new_string(&output)
        .expect("Failed to create Java string")
        .into_raw()
}

extern "system" fn native_recognize_song(
    env: JNIEnv,
    _class: JClass,
    samples: JFloatArray,
) -> jstring {
    let result = (|| -> Result<String, String> {
        let len = env
            .get_array_length(&samples)
            .map_err(|e| format!("Failed to get array length: {}", e))?
            as usize;

        let mut buf = vec![0.0f32; len];
        env.get_float_array_region(&samples, 0, &mut buf)
            .map_err(|e| format!("Failed to read float array: {}", e))?;

        let signature = SignatureGenerator::make_signature_from_buffer(&buf);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("Failed to create runtime: {}", e))?;

        let json_value = rt.block_on(async {
            let client = reqwest::Client::new();
            recognize_song_from_signature(&client, &signature).await
        }).map_err(|e| format!("Recognition failed: {}", e))?;

        serde_json::to_string(&json_value)
            .map_err(|e| format!("Failed to serialize response: {}", e))
    })();

    let output = match result {
        Ok(json) => json,
        Err(e) => format!("ERROR: {}", e),
    };

    env.new_string(&output)
        .expect("Failed to create Java string")
        .into_raw()
}

extern "system" fn native_recognize_from_signature(
    mut env: JNIEnv,
    _class: JClass,
    signature_uri: JString,
) -> jstring {
    let result = (|| -> Result<String, String> {
        let uri: String = env
            .get_string(&signature_uri)
            .map_err(|e| format!("Failed to read string: {}", e))?
            .into();

        let signature = crate::fingerprinting::signature_format::DecodedSignature::decode_from_uri(&uri)
            .map_err(|e| format!("Failed to decode signature: {}", e))?;

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("Failed to create runtime: {}", e))?;

        let json_value = rt.block_on(async {
            let client = reqwest::Client::new();
            recognize_song_from_signature(&client, &signature).await
        }).map_err(|e| format!("Recognition failed: {}", e))?;

        serde_json::to_string(&json_value)
            .map_err(|e| format!("Failed to serialize response: {}", e))
    })();

    let output = match result {
        Ok(json) => json,
        Err(e) => format!("ERROR: {}", e),
    };

    env.new_string(&output)
        .expect("Failed to create Java string")
        .into_raw()
}
