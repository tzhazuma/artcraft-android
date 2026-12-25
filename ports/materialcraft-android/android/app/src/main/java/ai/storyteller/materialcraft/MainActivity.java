package ai.storyteller.materialcraft;

/**
 * The Android entry point. android-activity launches this class (the manifest names it) and loads
 * libmain.so through the android.app.lib_name=main meta-data; the Rust side's android_main runs on
 * top of the GameActivity.
 */
public class MainActivity extends com.google.androidgamesdk.GameActivity {
}
