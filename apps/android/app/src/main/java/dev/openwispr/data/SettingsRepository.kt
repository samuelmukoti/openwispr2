// The user settings: the :core Settings JSON document in a Preferences
// DataStore (`datastore/settings.preferences_pb`, app-private).
//
// - The whole document is one string key, so the schema, defaults, migration
//   and validation all stay in :core (`Settings.load` / `toJson`).
// - A corrupt document, or one from a newer version, loads as the defaults
//   plus a LoadWarning. The original string is kept under a backup key when
//   the next save replaces it.
// - One instance per process ([SettingsRepository.get]), shared by the IME and
//   the Activity, as DataStore requires.
//
// API keys are never part of the settings; they live in SecretStore.

package dev.openwispr.data

import android.content.Context
import android.util.Log
import androidx.datastore.core.DataStore
import androidx.datastore.preferences.core.Preferences
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.emptyPreferences
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import dev.openwispr.core.LoadedSettings
import dev.openwispr.core.Settings
import java.io.IOException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.SharingStarted
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.catch
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.flow.stateIn

private val Context.settingsDataStore: DataStore<Preferences> by preferencesDataStore(name = "settings")

class SettingsRepository private constructor(
  private val store: DataStore<Preferences>,
  scope: CoroutineScope,
) {
  /**
   * The current settings (always validated) and any load warning. Starts as
   * the defaults until DataStore has read the file, which takes milliseconds.
   */
  val loaded: StateFlow<LoadedSettings> = store.data
    .catch { e ->
      // An unreadable file: use the defaults rather than crash the keyboard.
      if (e !is IOException) throw e
      Log.w(TAG, "couldn't read the settings (${e.javaClass.simpleName}); using defaults")
      emit(emptyPreferences())
    }
    .map { prefs -> Settings.load(prefs[SETTINGS_JSON]) }
    .stateIn(scope, SharingStarted.Eagerly, LoadedSettings(Settings().validate(), warning = null))

  /** The current settings, without suspending. */
  val current: Settings get() = loaded.value.settings

  /**
   * Applies [transform] to the stored settings and saves the validated result
   * atomically. Returns the saved settings.
   *
   * @throws IOException if the file can't be written.
   */
  suspend fun update(transform: (Settings) -> Settings): Settings {
    var saved = current
    store.edit { prefs ->
      val stored = prefs[SETTINGS_JSON]
      val before = Settings.load(stored)
      // Keep an unusable document around instead of silently overwriting it.
      if (before.warning != null && stored != null) prefs[SETTINGS_BACKUP_JSON] = stored
      saved = transform(before.settings).validate()
      prefs[SETTINGS_JSON] = saved.toJson()
    }
    return saved
  }

  companion object {
    private const val TAG = "SettingsRepository"

    private val SETTINGS_JSON = stringPreferencesKey("settings_json")

    /** The last unusable document, kept when a save replaced it. */
    private val SETTINGS_BACKUP_JSON = stringPreferencesKey("settings_json_backup")

    @Volatile private var instance: SettingsRepository? = null

    /** The process-wide repository. */
    fun get(context: Context): SettingsRepository = instance ?: synchronized(this) {
      instance ?: SettingsRepository(
        context.applicationContext.settingsDataStore,
        CoroutineScope(SupervisorJob() + Dispatchers.IO),
      ).also { instance = it }
    }
  }
}
