package ai.storyteller.stencilcraft;

import android.app.Activity;
import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.hardware.usb.UsbConstants;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbDeviceConnection;
import android.hardware.usb.UsbEndpoint;
import android.hardware.usb.UsbInterface;
import android.hardware.usb.UsbManager;
import android.os.Build;
import android.util.Log;

import org.json.JSONArray;
import org.json.JSONObject;

import java.util.Locale;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

/**
 * Android USB Host bridge for StencilCraft's cutters.
 *
 * <p>The desktop build opens cutter USB bulk pipes through nusb; Android apps cannot claim USB
 * interfaces from userspace, so this class does the same job with {@link UsbManager}: enumerate
 * devices, ask for per-device permission through a {@link PendingIntent} broadcast, claim the
 * interface with both a bulk OUT and a bulk IN endpoint, and move bytes with
 * {@link UsbDeviceConnection#bulkTransfer}. The Rust side ({@code src/transport.rs}) wraps this
 * in a {@code craft_machine::Transport}, so {@code craft-machine}'s GP-GL / HP-GL / G-code
 * encoders and send sessions run unchanged over the Android pipe.
 *
 * <p>All blocking calls ({@link #requestAndOpen}, {@link #write}, {@link #read}) are invoked from
 * the Rust cutter worker thread, never the UI thread. The Android UI work (receiver registration,
 * permission dialog) is posted to the activity's UI thread.
 */
public final class UsbBridge {
    private static final String TAG = "StencilCraftUSB";
    public static final String ACTION_USB_PERMISSION = "ai.storyteller.stencilcraft.USB_PERMISSION";
    private static final int WRITE_TIMEOUT_MS = 5000;
    private static final int READ_BUFFER = 4096;

    private final Activity activity;
    private final UsbManager manager;

    private UsbDeviceConnection connection;
    private UsbInterface claimedInterface;
    private UsbEndpoint endpointIn;
    private UsbEndpoint endpointOut;
    private String label = "";

    private volatile String lastError = "";
    private volatile boolean permissionGranted = false;
    private volatile CountDownLatch permissionLatch;
    private boolean receiverRegistered = false;

    private final BroadcastReceiver receiver = new BroadcastReceiver() {
        @Override
        public void onReceive(Context context, Intent intent) {
            if (intent == null || !ACTION_USB_PERMISSION.equals(intent.getAction())) {
                return;
            }
            boolean granted = intent.getBooleanExtra(UsbManager.EXTRA_PERMISSION_GRANTED, false);
            synchronized (UsbBridge.this) {
                permissionGranted = granted;
                CountDownLatch latch = permissionLatch;
                if (latch != null) {
                    latch.countDown();
                }
            }
            Log.i(TAG, "USB permission broadcast granted=" + granted);
        }
    };

    public UsbBridge(Activity activity) {
        this.activity = activity;
        this.manager = (UsbManager) activity.getSystemService(Context.USB_SERVICE);
    }

    public boolean hostSupported() {
        return activity.getPackageManager().hasSystemFeature(android.content.pm.PackageManager.FEATURE_USB_HOST);
    }

    public String lastError() {
        return lastError == null ? "" : lastError;
    }

    /** JSON: {@code {"supported":bool,"devices":[{deviceId,vendorId,productId,...}],"error":""}}. */
    public String listDevicesJson() {
        JSONObject root = new JSONObject();
        JSONArray devices = new JSONArray();
        try {
            root.put("supported", hostSupported());
            root.put("error", "");
            if (manager != null) {
                for (UsbDevice device : manager.getDeviceList().values()) {
                    JSONObject item = new JSONObject();
                    item.put("deviceId", device.getDeviceId());
                    item.put("vendorId", device.getVendorId());
                    item.put("productId", device.getProductId());
                    item.put("deviceName", safe(device.getDeviceName()));
                    item.put("productName", safe(device.getProductName()));
                    item.put("manufacturerName", safe(device.getManufacturerName()));
                    item.put("hasPermission", manager.hasPermission(device));
                    int interfaces = device.getInterfaceCount();
                    int bulkIn = 0;
                    int bulkOut = 0;
                    for (int i = 0; i < interfaces; i++) {
                        UsbInterface intf = device.getInterface(i);
                        for (int j = 0; j < intf.getEndpointCount(); j++) {
                            UsbEndpoint ep = intf.getEndpoint(j);
                            if (ep.getType() != UsbConstants.USB_ENDPOINT_XFER_BULK) {
                                continue;
                            }
                            if (ep.getDirection() == UsbConstants.USB_DIR_OUT) {
                                bulkOut++;
                            } else if (ep.getDirection() == UsbConstants.USB_DIR_IN) {
                                bulkIn++;
                            }
                        }
                    }
                    item.put("interfaceCount", interfaces);
                    item.put("hasBulkPair", bulkIn > 0 && bulkOut > 0);
                    devices.put(item);
                }
            }
            root.put("devices", devices);
        } catch (Throwable t) {
            Log.w(TAG, "listDevicesJson failed", t);
            try {
                root.put("error", String.valueOf(t));
                root.put("devices", devices);
            } catch (Throwable ignored) {
                // JSONObject only throws for non-finite numbers or unsupported keys.
            }
        }
        return root.toString();
    }

    public boolean hasPermission(int deviceId) {
        UsbDevice device = findDevice(deviceId);
        return device != null && manager != null && manager.hasPermission(device);
    }

    public boolean isConnected() {
        synchronized (this) {
            return connection != null;
        }
    }

    /**
     * Request permission (if needed), wait up to {@code timeoutMs} for the user's answer, then open
     * the device, claim the first interface with a bulk IN + bulk OUT pair, and remember the
     * endpoints. Called from the Rust worker thread; blocks while the system dialog is shown.
     */
    public boolean requestAndOpen(int deviceId, int timeoutMs) {
        lastError = "";
        if (manager == null) {
            lastError = "USB service unavailable";
            return false;
        }
        UsbDevice device = findDevice(deviceId);
        if (device == null) {
            lastError = "USB device not found (disconnected?)";
            return false;
        }
        if (!manager.hasPermission(device)) {
            ensureReceiver();
            CountDownLatch latch = new CountDownLatch(1);
            synchronized (this) {
                permissionLatch = latch;
                permissionGranted = false;
            }
            Intent intent = new Intent(ACTION_USB_PERMISSION);
            intent.setPackage(activity.getPackageName());
            int flags = PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_MUTABLE;
            PendingIntent pending = PendingIntent.getBroadcast(activity, 0, intent, flags);
            try {
                manager.requestPermission(device, pending);
            } catch (Throwable t) {
                lastError = "requestPermission: " + t;
                Log.w(TAG, lastError, t);
                return false;
            }
            try {
                boolean answered = latch.await(Math.max(1000, timeoutMs), TimeUnit.MILLISECONDS);
                if (!answered) {
                    lastError = "USB permission dialog timed out";
                    return false;
                }
            } catch (InterruptedException e) {
                Thread.currentThread().interrupt();
                lastError = "interrupted waiting for USB permission";
                return false;
            }
            if (!manager.hasPermission(device)) {
                lastError = "USB permission denied";
                return false;
            }
        }
        return openDevice(device);
    }

    private UsbDevice findDevice(int deviceId) {
        if (manager == null) {
            return null;
        }
        for (UsbDevice d : manager.getDeviceList().values()) {
            if (d.getDeviceId() == deviceId) {
                return d;
            }
        }
        return null;
    }

    private void ensureReceiver() {
        if (receiverRegistered) {
            return;
        }
        final CountDownLatch registered = new CountDownLatch(1);
        activity.runOnUiThread(() -> {
            try {
                if (!receiverRegistered) {
                    IntentFilter filter = new IntentFilter(ACTION_USB_PERMISSION);
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                        activity.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED);
                    } else {
                        activity.registerReceiver(receiver, filter);
                    }
                    receiverRegistered = true;
                }
            } catch (Throwable t) {
                lastError = "registerReceiver: " + t;
                Log.w(TAG, "registerReceiver failed", t);
            } finally {
                registered.countDown();
            }
        });
        try {
            if (!registered.await(3, TimeUnit.SECONDS)) {
                lastError = "registerReceiver timed out";
            }
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        }
    }

    private synchronized boolean openDevice(UsbDevice device) {
        closeLocked();
        UsbDeviceConnection conn;
        try {
            conn = manager.openDevice(device);
        } catch (Throwable t) {
            lastError = "openDevice: " + t;
            Log.w(TAG, lastError, t);
            return false;
        }
        if (conn == null) {
            lastError = "openDevice returned null (permission lost?)";
            return false;
        }
        UsbInterface foundInterface = null;
        UsbEndpoint out = null;
        UsbEndpoint in = null;
        for (int i = 0; i < device.getInterfaceCount(); i++) {
            UsbInterface intf = device.getInterface(i);
            UsbEndpoint candidateOut = null;
            UsbEndpoint candidateIn = null;
            for (int j = 0; j < intf.getEndpointCount(); j++) {
                UsbEndpoint ep = intf.getEndpoint(j);
                if (ep.getType() != UsbConstants.USB_ENDPOINT_XFER_BULK) {
                    continue;
                }
                if (ep.getDirection() == UsbConstants.USB_DIR_OUT && candidateOut == null) {
                    candidateOut = ep;
                } else if (ep.getDirection() == UsbConstants.USB_DIR_IN && candidateIn == null) {
                    candidateIn = ep;
                }
            }
            if (candidateOut != null && candidateIn != null) {
                foundInterface = intf;
                out = candidateOut;
                in = candidateIn;
                break;
            }
        }
        if (foundInterface == null || out == null || in == null) {
            try {
                conn.close();
            } catch (Throwable ignored) {
                // Closing a connection that has not claimed an interface cannot fail meaningfully.
            }
            lastError = "USB device has no bulk IN/OUT endpoint pair";
            return false;
        }
        boolean claimed;
        try {
            claimed = conn.claimInterface(foundInterface, true);
        } catch (Throwable t) {
            lastError = "claimInterface: " + t;
            claimed = false;
        }
        if (!claimed) {
            try {
                conn.close();
            } catch (Throwable ignored) {
                // Nothing was claimed.
            }
            lastError = "claimInterface failed (interface " + foundInterface.getId() + ")";
            return false;
        }
        connection = conn;
        claimedInterface = foundInterface;
        endpointOut = out;
        endpointIn = in;
        label = String.format(Locale.US, "usb:%04x:%04x", device.getVendorId(), device.getProductId());
        Log.i(TAG, "opened " + label + " bulk out=0x" + Integer.toHexString(out.getAddress())
                + " in=0x" + Integer.toHexString(in.getAddress()));
        return true;
    }

    /** Write all of {@code data} in chunks through the bulk OUT endpoint. */
    public synchronized boolean write(byte[] data) {
        UsbDeviceConnection conn = connection;
        UsbEndpoint ep = endpointOut;
        if (conn == null || ep == null) {
            lastError = "USB not open";
            return false;
        }
        if (data == null || data.length == 0) {
            return true;
        }
        int offset = 0;
        while (offset < data.length) {
            int length = Math.min(data.length - offset, 16384);
            int sent;
            try {
                sent = conn.bulkTransfer(ep, data, offset, length, WRITE_TIMEOUT_MS);
            } catch (Throwable t) {
                lastError = "bulk write: " + t;
                Log.w(TAG, lastError, t);
                return false;
            }
            if (sent <= 0) {
                lastError = "bulk write failed at byte " + offset + " of " + data.length;
                return false;
            }
            offset += sent;
        }
        return true;
    }

    /**
     * Read up to one bulk packet within {@code timeoutMs}. Returns an empty array on timeout (the
     * protocol layer treats no reply as "no data"), or {@code null} when the link is not open.
     */
    public synchronized byte[] read(int timeoutMs) {
        UsbDeviceConnection conn = connection;
        UsbEndpoint ep = endpointIn;
        if (conn == null || ep == null) {
            lastError = "USB not open";
            return null;
        }
        byte[] buffer = new byte[READ_BUFFER];
        int timeout = Math.max(1, timeoutMs);
        int received;
        try {
            received = conn.bulkTransfer(ep, buffer, buffer.length, timeout);
        } catch (Throwable t) {
            lastError = "bulk read: " + t;
            Log.w(TAG, lastError, t);
            return null;
        }
        if (received <= 0) {
            return new byte[0];
        }
        byte[] out = new byte[received];
        System.arraycopy(buffer, 0, out, 0, received);
        return out;
    }

    public synchronized void close() {
        closeLocked();
    }

    private void closeLocked() {
        if (connection != null) {
            try {
                if (claimedInterface != null) {
                    connection.releaseInterface(claimedInterface);
                }
            } catch (Throwable ignored) {
                // The device may already be gone.
            }
            try {
                connection.close();
            } catch (Throwable ignored) {
                // Closing twice is harmless.
            }
        }
        connection = null;
        claimedInterface = null;
        endpointIn = null;
        endpointOut = null;
    }

    private static String safe(String value) {
        return value == null ? "" : value;
    }
}
