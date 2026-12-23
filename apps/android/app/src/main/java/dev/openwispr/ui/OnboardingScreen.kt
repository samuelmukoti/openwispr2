// The Setup tab: a checklist that gets the keyboard working.
//
// 1. Enable the keyboard (system input method settings). The state comes from
//    InputMethodManager.enabledInputMethodList.
// 2. Select it (InputMethodManager.showInputMethodPicker).
// 3. Grant the microphone (the Activity's runtime permission launcher).
// 4. Download a quantized on-device model (ModelManager, with a progress bar).
//
// Steps 1-3 change outside the app, so they are re-read whenever the Activity
// resumes or its window regains focus (the IME picker is a dialog over the
// Activity, so closing it doesn't resume anything).
//
// Downloads run in a process-wide scope ([ModelDownloads]), so they keep going
// across rotation and while the user is in another app.

package dev.openwispr.ui

import android.Manifest
import android.content.ActivityNotFoundException
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.provider.Settings as AndroidSettings
import android.util.Log
import android.view.inputmethod.InputMethodManager
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.openwispr.R
import dev.openwispr.core.Settings
import dev.openwispr.data.DownloadState
import dev.openwispr.data.ModelException
import dev.openwispr.data.ModelInfo
import dev.openwispr.data.ModelManager
import dev.openwispr.ime.DictationImeService
import java.io.File
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient

/** What the UI shows for one model. */
sealed interface ModelStatus {
  data object NotInstalled : ModelStatus

  /** [progress] is `null` until the server has answered. */
  data class Downloading(val progress: DownloadState.Progress?) : ModelStatus

  data object Installed : ModelStatus

  data class Failed(val message: String) : ModelStatus
}

/**
 * Model downloads for the Activity, in a process-wide scope. One per process
 * ([ModelDownloads.get]); [status] has an entry for every Android model.
 */
class ModelDownloads private constructor(
  val manager: ModelManager,
  private val scope: CoroutineScope,
) {
  // Seeded synchronously (a few file stats), so an installed model never flashes a Download button.
  private val _status = MutableStateFlow<Map<String, ModelStatus>>(
    manager.models.associate { it.id to if (manager.isInstalled(it.id)) ModelStatus.Installed else ModelStatus.NotInstalled },
  )
  val status: StateFlow<Map<String, ModelStatus>> = _status.asStateFlow()

  private val jobs = ConcurrentHashMap<String, Job>()

  val models: List<ModelInfo> get() = manager.models

  /** Re-reads which models are installed (file checks on IO). Running downloads keep their state. */
  fun refresh() {
    scope.launch {
      val installed = manager.models.associate { it.id to manager.isInstalled(it.id) }
      _status.update { current ->
        installed.mapValues { (id, isInstalled) ->
          val previous = current[id]
          when {
            previous is ModelStatus.Downloading && jobs[id]?.isActive == true -> previous
            isInstalled -> ModelStatus.Installed
            // Keep the last error visible until the user retries.
            previous is ModelStatus.Failed -> previous
            else -> ModelStatus.NotInstalled
          }
        }
      }
    }
  }

  /** Starts downloading [id]. Does nothing if it is already downloading. */
  fun download(id: String) {
    if (jobs[id]?.isActive == true) return
    set(id, ModelStatus.Downloading(progress = null))
    jobs[id] = scope.launch {
      try {
        var shownBucket = -1L
        manager.download(id).collect { state ->
          when (state) {
            is DownloadState.Progress -> {
              // About 1000 chunks per model: only publish visible steps (0.5%).
              val bucket = if (state.total > 0) state.downloaded * PROGRESS_STEPS / state.total else 0
              if (bucket != shownBucket) {
                shownBucket = bucket
                set(id, ModelStatus.Downloading(state))
              }
            }
            is DownloadState.Installed -> set(id, ModelStatus.Installed)
          }
        }
      } catch (e: CancellationException) {
        // The .part file is already deleted.
        set(id, ModelStatus.NotInstalled)
        throw e
      } catch (e: ModelException) {
        Log.w(TAG, "model $id download failed (${e.javaClass.simpleName})")
        set(id, ModelStatus.Failed(e.message ?: GENERIC_FAILURE))
      } catch (e: Exception) {
        Log.w(TAG, "model $id download failed", e)
        set(id, ModelStatus.Failed(GENERIC_FAILURE))
      }
    }
  }

  fun cancel(id: String) {
    jobs[id]?.cancel()
  }

  /** Stops any download of [id] and deletes the model. */
  fun delete(id: String) {
    scope.launch {
      jobs[id]?.let { job ->
        job.cancel()
        job.join()
      }
      try {
        manager.delete(id)
        set(id, ModelStatus.NotInstalled)
      } catch (e: ModelException) {
        Log.w(TAG, "couldn't delete model $id (${e.javaClass.simpleName})")
        set(id, ModelStatus.Failed(e.message ?: "Couldn't delete the model."))
      }
    }
  }

  private fun set(id: String, status: ModelStatus) {
    _status.update { it + (id to status) }
  }

  companion object {
    private const val TAG = "ModelDownloads"
    private const val PROGRESS_STEPS = 200L
    private const val GENERIC_FAILURE = "The model download failed."

    @Volatile private var instance: ModelDownloads? = null

    /** The process-wide instance. Models go to `filesDir/models`, where the IME loads them. */
    fun get(context: Context): ModelDownloads = instance ?: synchronized(this) {
      instance ?: ModelDownloads(
        ModelManager(File(context.applicationContext.filesDir, DictationImeService.MODELS_DIR), OkHttpClient()),
        CoroutineScope(SupervisorJob() + Dispatchers.IO),
      ).also { instance = it }
    }
  }
}

/** The parts of the checklist that change outside the app. */
private data class SystemSetup(val imeEnabled: Boolean, val imeSelected: Boolean, val micGranted: Boolean) {
  companion object {
    fun read(context: Context): SystemSetup {
      val imm = context.getSystemService(InputMethodManager::class.java)
      val ours = ComponentName(context, DictationImeService::class.java)
      val enabled = imm?.enabledInputMethodList.orEmpty().any { it.component == ours }
      val selected = enabled && currentInputMethod(context, imm) == ours
      val mic = context.checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED
      return SystemSetup(enabled, selected, mic)
    }

    private fun currentInputMethod(context: Context, imm: InputMethodManager?): ComponentName? =
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
        imm?.currentInputMethodInfo?.component
      } else {
        AndroidSettings.Secure.getString(context.contentResolver, AndroidSettings.Secure.DEFAULT_INPUT_METHOD)
          ?.let(ComponentName::unflattenFromString)
      }
  }
}

@Composable
fun OnboardingScreen(
  settings: Settings,
  downloads: ModelDownloads,
  editor: SettingsEditor,
  micBlocked: Boolean,
  onRequestMic: () -> Unit,
  showMessage: (String) -> Unit,
) {
  val context = LocalContext.current
  var setup by remember { mutableStateOf(SystemSetup.read(context)) }
  val windowFocused = LocalWindowInfo.current.isWindowFocused
  LifecycleResumeEffect(Unit) {
    setup = SystemSetup.read(context)
    downloads.refresh()
    onPauseOrDispose { }
  }
  LaunchedEffect(windowFocused) {
    if (windowFocused) setup = SystemSetup.read(context)
  }

  val statuses by downloads.status.collectAsStateWithLifecycle()
  val selectedModel = settings.stt.localModel
  val modelReady = statuses[selectedModel] == ModelStatus.Installed

  ScreenColumn {
    Text(
      "Set up the OpenWispr keyboard. Then tap the mic in any text field to dictate.",
      style = MaterialTheme.typography.bodyLarge,
    )

    StepCard(
      number = 1,
      title = "Enable the keyboard",
      description = "Turn on \"${stringResource(R.string.ime_name)}\" in the system keyboard settings.",
      done = setup.imeEnabled,
    ) {
      Button(onClick = { open(context, Intent(AndroidSettings.ACTION_INPUT_METHOD_SETTINGS), showMessage) }) {
        Text("Open keyboard settings")
      }
    }

    StepCard(
      number = 2,
      title = "Select it",
      description = "Make OpenWispr the current keyboard. You can switch back any time with the keyboard " +
        "button on its bottom row.",
      done = setup.imeSelected,
    ) {
      Button(
        enabled = setup.imeEnabled,
        onClick = { context.getSystemService(InputMethodManager::class.java)?.showInputMethodPicker() },
      ) {
        Text("Choose keyboard")
      }
    }

    StepCard(
      number = 3,
      title = "Allow the microphone",
      description = "Audio is only recorded while you hold or tap the mic key.",
      done = setup.micGranted,
    ) {
      if (micBlocked) {
        Text(
          "Microphone access was denied. Allow it in the app settings under Permissions.",
          style = MaterialTheme.typography.bodySmall,
        )
        Button(onClick = { open(context, appDetailsIntent(context), showMessage) }) { Text("Open app settings") }
      } else {
        Button(onClick = onRequestMic) { Text("Allow microphone") }
      }
    }

    StepCard(
      number = 4,
      title = "Download a speech model",
      description = "The on-device model is used for private, offline dictation, and as the fallback when " +
        "the cloud engine fails. The selected model is used.",
      done = modelReady,
    ) {
      Column(Modifier.selectableGroup()) {
        downloads.models.forEach { model ->
          ModelRow(
            model = model,
            status = statuses[model.id] ?: ModelStatus.NotInstalled,
            selected = model.id == selectedModel,
            onSelect = { editor.update { it.copy(stt = it.stt.copy(localModel = model.id)) } },
            onDownload = { downloads.download(model.id) },
            onCancel = { downloads.cancel(model.id) },
            onDelete = { downloads.delete(model.id) },
          )
        }
      }
    }

    if (setup.imeEnabled && setup.imeSelected && setup.micGranted && modelReady) {
      SectionHeader("Try it")
      var sample by remember { mutableStateOf("") }
      OutlinedTextField(
        value = sample,
        onValueChange = { sample = it },
        label = { Text("Tap here, then tap the mic") },
        modifier = Modifier.fillMaxWidth(),
        minLines = 3,
      )
    }
  }
}

@Composable
private fun StepCard(
  number: Int,
  title: String,
  description: String,
  done: Boolean,
  actions: @Composable () -> Unit,
) {
  Card(Modifier.fillMaxWidth()) {
    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
      Row(verticalAlignment = Alignment.CenterVertically) {
        Surface(
          shape = CircleShape,
          color = if (done) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.surfaceVariant,
          contentColor = if (done) MaterialTheme.colorScheme.onPrimary else MaterialTheme.colorScheme.onSurfaceVariant,
          modifier = Modifier.size(28.dp),
        ) {
          Row(horizontalArrangement = Arrangement.Center, verticalAlignment = Alignment.CenterVertically) {
            Text(if (done) "✓" else number.toString(), style = MaterialTheme.typography.labelLarge)
          }
        }
        Spacer(Modifier.width(12.dp))
        Column {
          Text(title, style = MaterialTheme.typography.titleMedium)
          if (done) Text("Done", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.primary)
        }
      }
      Text(description, style = MaterialTheme.typography.bodyMedium)
      actions()
    }
  }
}

@Composable
private fun ModelRow(
  model: ModelInfo,
  status: ModelStatus,
  selected: Boolean,
  onSelect: () -> Unit,
  onDownload: () -> Unit,
  onCancel: () -> Unit,
  onDelete: () -> Unit,
) {
  Column(Modifier.fillMaxWidth().padding(vertical = 4.dp)) {
    RadioRow(
      label = model.id,
      description = "${formatMegabytes(model.sizeBytes)} · " +
        if ("*" in model.languages) "multilingual" else "English only",
      selected = selected,
      onSelect = onSelect,
    )
    Row(Modifier.padding(start = 36.dp), verticalAlignment = Alignment.CenterVertically) {
      when (status) {
        ModelStatus.NotInstalled -> OutlinedButton(onClick = onDownload) { Text("Download") }
        is ModelStatus.Failed -> Column {
          Text(status.message, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
          OutlinedButton(onClick = onDownload) { Text("Retry") }
        }
        is ModelStatus.Downloading -> Column(Modifier.weight(1f)) {
          val progress = status.progress
          if (progress == null) {
            LinearProgressIndicator(Modifier.fillMaxWidth())
            Text("Connecting…", style = MaterialTheme.typography.bodySmall)
          } else {
            LinearProgressIndicator(progress = { progress.fraction }, modifier = Modifier.fillMaxWidth())
            Text(
              "${formatMegabytes(progress.downloaded)} of ${formatMegabytes(progress.total)}",
              style = MaterialTheme.typography.bodySmall,
            )
          }
          TextButton(onClick = onCancel) { Text("Cancel") }
        }
        ModelStatus.Installed -> {
          Text("Installed", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.primary)
          Spacer(Modifier.width(8.dp))
          TextButton(onClick = onDelete) { Text("Delete") }
        }
      }
    }
  }
}

private fun formatMegabytes(bytes: Long): String = String.format(Locale.getDefault(), "%.1f MB", bytes / 1_000_000.0)

private fun appDetailsIntent(context: Context): Intent =
  Intent(AndroidSettings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", context.packageName, null))

/** Starts a system screen; some devices lack them. */
private fun open(context: Context, intent: Intent, showMessage: (String) -> Unit) {
  try {
    context.startActivity(intent)
  } catch (e: ActivityNotFoundException) {
    Log.w("OnboardingScreen", "no activity for ${intent.action}")
    showMessage("This device has no screen for that. Open the system Settings app instead.")
  }
}
