//! `craft_machine::Transport` implementations over Android's USB Host and Bluetooth SPP APIs.
//!
//! Upstream `craft-machine` only ships nusb (no Android backend) and bluer (BlueZ D-Bus, Linux
//! only). These transports plug the same `Transport` trait into `UsbBridge.java` / `BtBridge.java`
//! so `MachineDriver`, `PacketTransport`, the GP-GL/HP-GL/G-code encoders and the send session run
//! unchanged on Android.

use std::time::Duration;

use stencilcraft_machine::{MachineError, Transport};

use crate::jni_bridge;

/// Default read timeout for interactive sessions (same as upstream `craft-machine`).
const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(5);

fn timeout_ms(timeout: Duration) -> i32 {
    let millis = timeout.as_millis().min(i32::MAX as u128).max(1);
    millis as i32
}

/// USB OTG bulk transport via `UsbManager` / `UsbDeviceConnection.bulkTransfer`.
pub struct UsbTransport {
    activity: usize,
    label: String,
}

impl UsbTransport {
    /// Request permission if needed, open the device, claim its bulk interface and return a pipe.
    pub fn open(activity: usize, device_id: i32, timeout_ms: i32) -> Result<Self, MachineError> {
        let opened = jni_bridge::usb_request_and_open(activity, device_id, timeout_ms).map_err(MachineError::Transport)?;
        if !opened {
            let detail = jni_bridge::usb_last_error(activity).unwrap_or_default();
            let message = if detail.is_empty() {
                format!("USB open failed for device {device_id}")
            } else {
                format!("USB open failed for device {device_id}: {detail}")
            };
            return Err(MachineError::Transport(message));
        }
        Ok(Self { activity, label: format!("android-usb device {device_id}") })
    }
}

impl Transport for UsbTransport {
    fn write(&mut self, data: &[u8]) -> Result<usize, MachineError> {
        if data.is_empty() {
            return Ok(0);
        }
        let written = jni_bridge::usb_write(self.activity, data).map_err(MachineError::Transport)?;
        if written {
            Ok(data.len())
        } else {
            let detail = jni_bridge::usb_last_error(self.activity).unwrap_or_default();
            Err(MachineError::Transport(format!("USB write failed: {detail}")))
        }
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<usize, MachineError> {
        self.read_timeout(buf, DEFAULT_READ_TIMEOUT)
    }

    fn read_timeout(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, MachineError> {
        let bytes = jni_bridge::usb_read(self.activity, timeout_ms(timeout)).map_err(MachineError::Transport)?;
        let count = bytes.len().min(buf.len());
        buf[..count].copy_from_slice(&bytes[..count]);
        Ok(count)
    }

    fn is_open(&self) -> bool {
        jni_bridge::usb_is_connected(self.activity).unwrap_or(false)
    }

    fn close(&mut self) -> Result<(), MachineError> {
        let _ = jni_bridge::usb_close(self.activity);
        Ok(())
    }

    fn describe(&self) -> String {
        self.label.clone()
    }
}

impl Drop for UsbTransport {
    fn drop(&mut self) {
        let _ = jni_bridge::usb_close(self.activity);
    }
}

/// Bluetooth Classic SPP (RFCOMM) transport via `BluetoothSocket`.
pub struct BtTransport {
    activity: usize,
    label: String,
}

impl BtTransport {
    /// Connect an RFCOMM SPP socket to a bonded Bluetooth cutter.
    pub fn open(activity: usize, mac: &str, timeout_ms: i32) -> Result<Self, MachineError> {
        let connected = jni_bridge::bt_connect_spp(activity, mac, timeout_ms).map_err(MachineError::Transport)?;
        if !connected {
            let detail = jni_bridge::bt_last_error(activity).unwrap_or_default();
            let message = if detail.is_empty() {
                format!("Bluetooth SPP connect failed for {mac}")
            } else {
                format!("Bluetooth SPP connect failed for {mac}: {detail}")
            };
            return Err(MachineError::Transport(message));
        }
        Ok(Self { activity, label: format!("android-bt-spp {mac}") })
    }
}

impl Transport for BtTransport {
    fn write(&mut self, data: &[u8]) -> Result<usize, MachineError> {
        if data.is_empty() {
            return Ok(0);
        }
        let written = jni_bridge::bt_write(self.activity, data).map_err(MachineError::Transport)?;
        if written {
            Ok(data.len())
        } else {
            let detail = jni_bridge::bt_last_error(self.activity).unwrap_or_default();
            Err(MachineError::Transport(format!("Bluetooth write failed: {detail}")))
        }
    }

    fn read(&mut self, buf: &mut [u8]) -> Result<usize, MachineError> {
        self.read_timeout(buf, DEFAULT_READ_TIMEOUT)
    }

    fn read_timeout(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize, MachineError> {
        let bytes = jni_bridge::bt_read(self.activity, timeout_ms(timeout)).map_err(MachineError::Transport)?;
        let count = bytes.len().min(buf.len());
        buf[..count].copy_from_slice(&bytes[..count]);
        Ok(count)
    }

    fn is_open(&self) -> bool {
        jni_bridge::bt_is_connected(self.activity).unwrap_or(false)
    }

    fn close(&mut self) -> Result<(), MachineError> {
        let _ = jni_bridge::bt_close(self.activity);
        Ok(())
    }

    fn describe(&self) -> String {
        self.label.clone()
    }
}

impl Drop for BtTransport {
    fn drop(&mut self) {
        let _ = jni_bridge::bt_close(self.activity);
    }
}
