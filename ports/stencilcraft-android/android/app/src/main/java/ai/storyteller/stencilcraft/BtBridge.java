package ai.storyteller.stencilcraft;

import android.Manifest;
import android.app.Activity;
import android.bluetooth.BluetoothAdapter;
import android.bluetooth.BluetoothDevice;
import android.bluetooth.BluetoothManager;
import android.bluetooth.BluetoothSocket;
import android.content.Context;
import android.content.pm.PackageManager;
import android.os.Build;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.Arrays;
import java.util.Set;
import java.util.UUID;

/**
 * Android Bluetooth Classic SPP (RFCOMM) bridge for StencilCraft's cutters.
 *
 * <p>On desktop Linux Bluetooth Classic is handled by bluer over BlueZ D-Bus, which does not exist
 * inside an Android app sandbox. This class uses the public Android Bluetooth APIs instead: list
 * bonded devices with {@code getBondedDevices()}, connect with
 * {@code createRfcommSocketToServiceRecord(SPP_UUID)}, and stream bytes over the socket's input
 * and output streams. The Rust side ({@code src/transport.rs}) wraps this in a
 * {@code craft_machine::Transport}; the upstream GP-GL protocol encoder and send session are
 * unchanged.
 *
 * <p>{@link #connectSpp} blocks while RFCOMM connects and must run on the Rust worker thread.
 * {@code BLUETOOTH_CONNECT} is a runtime permission on Android 12+; {@link #requestConnectPermission}
 * posts the system request to the activity's UI thread.
 */
public final class BtBridge {
    private static final String TAG = "StencilCraftBT";
    /** Standard Serial Port Profile service UUID. */
    public static final UUID SPP_UUID = UUID.fromString("00001101-0000-1000-8000-00805f9b34fb");
    private static final int READ_BUFFER = 4096;
    private static final int PERMISSION_REQUEST = 0x5B70;

    private final Activity activity;

    private BluetoothSocket socket;
    private InputStream input;
    private OutputStream output;
    private String connectedMac = "";
    private volatile String lastError = "";

    public BtBridge(Activity activity) {
        this.activity = activity;
    }

    public String lastError() {
        return lastError == null ? "" : lastError;
    }

    public boolean hasConnectPermission() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) {
            return true;
        }
        return activity.checkSelfPermission(Manifest.permission.BLUETOOTH_CONNECT)
                == PackageManager.PERMISSION_GRANTED;
    }

    /** Ask for {@code BLUETOOTH_CONNECT} on the UI thread; the answer arrives asynchronously. */
    public void requestConnectPermission() {
        if (hasConnectPermission()) {
            return;
        }
        activity.runOnUiThread(() -> {
            try {
                activity.requestPermissions(
                        new String[] { Manifest.permission.BLUETOOTH_CONNECT },
                        PERMISSION_REQUEST);
            } catch (Throwable t) {
                lastError = "requestPermissions: " + t;
                Log.w(TAG, lastError, t);
            }
        });
    }

    private BluetoothAdapter adapter() {
        try {
            BluetoothManager manager = (BluetoothManager) activity.getSystemService(Context.BLUETOOTH_SERVICE);
            return manager == null ? null : manager.getAdapter();
        } catch (Throwable t) {
            lastError = "Bluetooth service: " + t;
            Log.w(TAG, lastError, t);
            return null;
        }
    }

    /**
     * JSON: {@code {"available":bool,"enabled":bool,"permission":bool,"devices":[{"name","address","bonded"}],"error":""}}.
     */
    public String listBondedJson() {
        JSONObject root = new JSONObject();
        JSONArray devices = new JSONArray();
        try {
            BluetoothAdapter adapter = adapter();
            boolean permission = hasConnectPermission();
            root.put("available", adapter != null);
            root.put("enabled", adapter != null && adapter.isEnabled());
            root.put("permission", permission);
            root.put("error", lastError);
            if (adapter != null && permission) {
                try {
                    Set<BluetoothDevice> bonded = adapter.getBondedDevices();
                    if (bonded != null) {
                        for (BluetoothDevice device : bonded) {
                            JSONObject item = new JSONObject();
                            String name = "";
                            try {
                                name = device.getName();
                            } catch (SecurityException ignored) {
                                // Without BLUETOOTH_CONNECT the name is hidden; address still lists.
                            }
                            item.put("name", name == null || name.isEmpty() ? "(unnamed)" : name);
                            item.put("address", device.getAddress());
                            item.put("bonded", true);
                            devices.put(item);
                        }
                    }
                } catch (SecurityException e) {
                    root.put("permission", false);
                    root.put("error", "BLUETOOTH_CONNECT denied: " + e.getMessage());
                }
            }
            root.put("devices", devices);
        } catch (Throwable t) {
            Log.w(TAG, "listBondedJson failed", t);
            try {
                root.put("error", String.valueOf(t));
                root.put("devices", devices);
            } catch (Throwable ignored) {
                // JSONObject only throws for non-finite numbers or unsupported keys.
            }
        }
        return root.toString();
    }

    public boolean isConnected() {
        synchronized (this) {
            BluetoothSocket s = socket;
            return s != null && s.isConnected();
        }
    }

    /**
     * Connect an RFCOMM SPP socket to {@code mac}. Blocks while connecting; call from the worker
     * thread. Returns true once the streams are ready.
     */
    public boolean connectSpp(String mac, int timeoutMs) {
        lastError = "";
        if (mac == null || mac.trim().isEmpty()) {
            lastError = "no Bluetooth address selected";
            return false;
        }
        if (!hasConnectPermission()) {
            lastError = "BLUETOOTH_CONNECT permission not granted";
            return false;
        }
        BluetoothAdapter adapter = adapter();
        if (adapter == null) {
            lastError = "Bluetooth adapter unavailable";
            return false;
        }
        if (!adapter.isEnabled()) {
            lastError = "Bluetooth is off";
            return false;
        }
        synchronized (this) {
            closeLocked();
        }
        try {
            adapter.cancelDiscovery();
        } catch (SecurityException ignored) {
            // Discovery is optional for a bonded device.
        }
        BluetoothDevice device;
        try {
            device = adapter.getRemoteDevice(mac.trim());
        } catch (IllegalArgumentException e) {
            lastError = "invalid Bluetooth address";
            return false;
        }
        BluetoothSocket candidate = null;
        try {
            candidate = device.createRfcommSocketToServiceRecord(SPP_UUID);
            Log.i(TAG, "connecting SPP to " + mac + " (timeout hint " + timeoutMs + " ms)");
            candidate.connect();
            synchronized (this) {
                socket = candidate;
                input = candidate.getInputStream();
                output = candidate.getOutputStream();
                connectedMac = mac.trim();
            }
            Log.i(TAG, "SPP connected to " + connectedMac);
            return true;
        } catch (IOException | SecurityException e) {
            lastError = "SPP connect to " + mac + " failed: " + e.getMessage();
            Log.w(TAG, lastError, e);
            if (candidate != null) {
                try {
                    candidate.close();
                } catch (IOException ignored) {
                    // The failed socket is already unusable.
                }
            }
            return false;
        }
    }

    public boolean write(byte[] data) {
        OutputStream out = null;
        synchronized (this) {
            out = output;
        }
        if (out == null) {
            lastError = "Bluetooth not connected";
            return false;
        }
        if (data == null || data.length == 0) {
            return true;
        }
        try {
            out.write(data);
            out.flush();
            return true;
        } catch (IOException e) {
            lastError = "SPP write: " + e.getMessage();
            Log.w(TAG, lastError, e);
            return false;
        }
    }

    /**
     * Read whatever has arrived within {@code timeoutMs}. {@link android.bluetooth.BluetoothSocket}
     * has no read timeout setter, so poll {@link InputStream#available()} until the deadline; once
     * bytes are available read them without blocking for another packet. Returns an empty array on
     * timeout, or {@code null} when the link is closed/failed.
     */
    public byte[] read(int timeoutMs) {
        InputStream in;
        BluetoothSocket s;
        synchronized (this) {
            in = input;
            s = socket;
        }
        if (in == null || s == null) {
            lastError = "Bluetooth not connected";
            return null;
        }
        long deadline = System.currentTimeMillis() + Math.max(1, timeoutMs);
        try {
            while (true) {
                if (!s.isConnected()) {
                    lastError = "SPP peer closed the connection";
                    return null;
                }
                int available = in.available();
                if (available > 0) {
                    byte[] buffer = new byte[Math.min(Math.max(available, 1), READ_BUFFER)];
                    int count = in.read(buffer, 0, buffer.length);
                    if (count <= 0) {
                        lastError = "SPP peer closed the connection";
                        return null;
                    }
                    return Arrays.copyOf(buffer, count);
                }
                if (System.currentTimeMillis() >= deadline) {
                    return new byte[0];
                }
                try {
                    Thread.sleep(20);
                } catch (InterruptedException e) {
                    Thread.currentThread().interrupt();
                    lastError = "interrupted waiting for Bluetooth data";
                    return null;
                }
            }
        } catch (IOException e) {
            lastError = "SPP read: " + e.getMessage();
            Log.w(TAG, lastError, e);
            return null;
        }
    }

    public synchronized void close() {
        closeLocked();
    }

    private void closeLocked() {
        try {
            if (input != null) {
                input.close();
            }
        } catch (IOException ignored) {
            // Closing a broken stream is best effort.
        }
        try {
            if (output != null) {
                output.close();
            }
        } catch (IOException ignored) {
            // Closing a broken stream is best effort.
        }
        if (socket != null) {
            try {
                socket.close();
            } catch (IOException ignored) {
                // Closing an already-closed socket is harmless.
            }
        }
        input = null;
        output = null;
        socket = null;
        connectedMac = "";
    }
}
