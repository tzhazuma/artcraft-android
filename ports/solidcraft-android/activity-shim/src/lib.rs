//! Feature-unification shim for isolated SolidCraft Android package batches.
//!
//! The Android GameActivity backend is selected through eframe's `android-game-activity` feature,
//! which apps/solidcraft-android enables. When a batch builds a subset of workspace packages
//! without the app crate in the same cargo invocation, nothing enables that feature and
//! `android-activity` compiles with no backend (E0583 `activity_impl`). Building this crate in
//! the same invocation re-enables the feature for the whole batch; it contributes no code.
