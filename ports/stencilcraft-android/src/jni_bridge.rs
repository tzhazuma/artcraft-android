//! JNI calls into `MainActivity`'s Android hardware bridges (`UsbBridge.java`, `BtBridge.java`).
//!
//! Same pattern as the other Android overlays' `saf.rs`: `ndk_context::android_context()` hands
//! out the process JavaVM and the running activity pointer; each call attaches the calling (cutter
//! worker) thread, wraps the pointer in a `JObject`, and invokes one public method on
//! `MainActivity`. Strings travel as JSON so the shape of a device list is parsed on the Rust side
//! with `serde_json`; byte arrays are copied directly.

use jni::objects::{JByteArray, JObject, JString, JValue};
use jni::{JavaVM, jni_sig, jni_str};

#[allow(unsafe_code)]
fn with_activity<T>(
    activity: usize,
    body: impl FnOnce(&mut jni::Env<'_>, &JObject<'_>) -> jni::errors::Result<T>,
) -> Result<T, String> {
    let ctx = ndk_context::android_context();
    // SAFETY: `ndk_context` is set up by android-activity before `android_main` runs and stays
    // valid for the life of the process; `from_raw` only wraps the JVM pointer.
    let vm = unsafe { JavaVM::from_raw(ctx.vm().cast()) };
    vm.attach_current_thread(|env| {
        // SAFETY: `activity` is `AndroidApp::activity_as_ptr()`, the running activity, valid for
        // the whole process; `JObject::from_raw` borrows it for this JNI frame.
        let activity_obj = unsafe { JObject::from_raw(env, activity as *mut _) };
        body(env, &activity_obj)
    })
    .map_err(|e| format!("JNI call failed: {e:?}"))
}

fn call_string(activity: usize, body: impl FnOnce(&mut jni::Env<'_>, &JObject<'_>) -> jni::errors::Result<String>) -> Result<String, String> {
    with_activity(activity, body)
}

// ---- USB OTG ---------------------------------------------------------------------------------

pub fn usb_list_json(activity: usize) -> Result<String, String> {
    call_string(activity, |env, act| {
        let value = env.call_method(act, jni_str!("usbListDevicesJson"), jni_sig!("()Ljava/lang/String;"), &[])?;
        let obj = value.l()?;
        let text = JString::cast_local(env, obj)?;
        text.try_to_string(env)
    })
}

pub fn usb_host_supported(activity: usize) -> Result<bool, String> {
    with_activity(activity, |env, act| {
        let value = env.call_method(act, jni_str!("usbHostSupported"), jni_sig!("()Z"), &[])?;
        value.z()
    })
}

pub fn usb_has_permission(activity: usize, device_id: i32) -> Result<bool, String> {
    with_activity(activity, |env, act| {
        let value = env.call_method(act, jni_str!("usbHasPermission"), jni_sig!("(I)Z"), &[JValue::Int(device_id)])?;
        value.z()
    })
}

pub fn usb_request_and_open(activity: usize, device_id: i32, timeout_ms: i32) -> Result<bool, String> {
    with_activity(activity, |env, act| {
        let value = env.call_method(
            act,
            jni_str!("usbRequestAndOpen"),
            jni_sig!("(II)Z"),
            &[JValue::Int(device_id), JValue::Int(timeout_ms)],
        )?;
        value.z()
    })
}

pub fn usb_write(activity: usize, data: &[u8]) -> Result<bool, String> {
    with_activity(activity, |env, act| {
        let array = env.byte_array_from_slice(data)?;
        let value = env.call_method(act, jni_str!("usbWrite"), jni_sig!("([B)Z"), &[JValue::Object(&array)])?;
        value.z()
    })
}

pub fn usb_read(activity: usize, timeout_ms: i32) -> Result<Vec<u8>, String> {
    with_activity(activity, |env, act| {
        let value = env.call_method(act, jni_str!("usbRead"), jni_sig!("(I)[B"), &[JValue::Int(timeout_ms)])?;
        let obj = value.l()?;
        let array = JByteArray::cast_local(env, obj)?;
        env.convert_byte_array(&array)
    })
    .map_err(|e| format!("USB read: {e}"))
}

pub fn usb_close(activity: usize) -> Result<(), String> {
    with_activity(activity, |env, act| {
        env.call_method(act, jni_str!("usbClose"), jni_sig!("()V"), &[])?;
        Ok(())
    })
}

pub fn usb_is_connected(activity: usize) -> Result<bool, String> {
    with_activity(activity, |env, act| {
        let value = env.call_method(act, jni_str!("usbIsConnected"), jni_sig!("()Z"), &[])?;
        value.z()
    })
}

pub fn usb_last_error(activity: usize) -> Result<String, String> {
    call_string(activity, |env, act| {
        let value = env.call_method(act, jni_str!("usbLastError"), jni_sig!("()Ljava/lang/String;"), &[])?;
        let obj = value.l()?;
        let text = JString::cast_local(env, obj)?;
        text.try_to_string(env)
    })
}

// ---- Bluetooth SPP ---------------------------------------------------------------------------

pub fn bt_list_json(activity: usize) -> Result<String, String> {
    call_string(activity, |env, act| {
        let value = env.call_method(act, jni_str!("btListBondedJson"), jni_sig!("()Ljava/lang/String;"), &[])?;
        let obj = value.l()?;
        let text = JString::cast_local(env, obj)?;
        text.try_to_string(env)
    })
}

pub fn bt_has_connect_permission(activity: usize) -> Result<bool, String> {
    with_activity(activity, |env, act| {
        let value = env.call_method(act, jni_str!("btHasConnectPermission"), jni_sig!("()Z"), &[])?;
        value.z()
    })
}

pub fn bt_request_connect_permission(activity: usize) -> Result<(), String> {
    with_activity(activity, |env, act| {
        env.call_method(act, jni_str!("btRequestConnectPermission"), jni_sig!("()V"), &[])?;
        Ok(())
    })
}

pub fn bt_connect_spp(activity: usize, mac: &str, timeout_ms: i32) -> Result<bool, String> {
    with_activity(activity, |env, act| {
        let address = env.new_string(mac)?;
        let value = env.call_method(
            act,
            jni_str!("btConnectSpp"),
            jni_sig!("(Ljava/lang/String;I)Z"),
            &[JValue::Object(&address), JValue::Int(timeout_ms)],
        )?;
        value.z()
    })
}

pub fn bt_write(activity: usize, data: &[u8]) -> Result<bool, String> {
    with_activity(activity, |env, act| {
        let array = env.byte_array_from_slice(data)?;
        let value = env.call_method(act, jni_str!("btWrite"), jni_sig!("([B)Z"), &[JValue::Object(&array)])?;
        value.z()
    })
}

pub fn bt_read(activity: usize, timeout_ms: i32) -> Result<Vec<u8>, String> {
    with_activity(activity, |env, act| {
        let value = env.call_method(act, jni_str!("btRead"), jni_sig!("(I)[B"), &[JValue::Int(timeout_ms)])?;
        let obj = value.l()?;
        let array = JByteArray::cast_local(env, obj)?;
        env.convert_byte_array(&array)
    })
    .map_err(|e| format!("Bluetooth read: {e}"))
}

pub fn bt_close(activity: usize) -> Result<(), String> {
    with_activity(activity, |env, act| {
        env.call_method(act, jni_str!("btClose"), jni_sig!("()V"), &[])?;
        Ok(())
    })
}

pub fn bt_is_connected(activity: usize) -> Result<bool, String> {
    with_activity(activity, |env, act| {
        let value = env.call_method(act, jni_str!("btIsConnected"), jni_sig!("()Z"), &[])?;
        value.z()
    })
}

pub fn bt_last_error(activity: usize) -> Result<String, String> {
    call_string(activity, |env, act| {
        let value = env.call_method(act, jni_str!("btLastError"), jni_sig!("()Ljava/lang/String;"), &[])?;
        let obj = value.l()?;
        let text = JString::cast_local(env, obj)?;
        text.try_to_string(env)
    })
}
