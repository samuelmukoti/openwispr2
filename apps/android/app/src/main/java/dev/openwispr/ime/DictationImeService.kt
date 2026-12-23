// The OpenWispr dictation keyboard. This is the ONLY class that touches
// InputConnection, EditorInfo and ClipboardManager: it adapts them to the
// plain Kotlin ports in ImeController.kt and leaves the dictation logic to
// ImeController.
//
// - The input view is classic Views (res/layout/ime_view.xml): a big mic
//   button, a status line, and switch-keyboard, space, backspace and enter keys.
// - Field tracking: onStartInput/onFinishInput follow the focused field;
//   onStartInputView re-attaches it after the view was hidden. A recording
//   never continues behind a hidden keyboard.
// - The whisper model is loaded lazily on the first show and released in
//   onDestroy.
// - Data: settings from SettingsRepository (DataStore), API keys from
//   SecretStore (Keystore) read per dictation, the local model at
//   ModelManager's path (filesDir/models/<manifest file>), and finished
//   dictations appended to HistoryStore (filesDir/history.jsonl).
//
// Threading: every framework callback, and the controller, run on the main thread.
//
// Privacy: no transcript text is logged.

package dev.openwispr.ime

import android.Manifest
import android.annotation.SuppressLint
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.content.pm.PackageManager
import android.inputmethodservice.InputMethodService
import android.os.Build
import android.os.Bundle
import android.text.InputType
import android.util.Log
import android.view.HapticFeedbackConstants
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.WindowInsets
import android.view.accessibility.AccessibilityNodeInfo
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.Button
import android.widget.ImageButton
import android.widget.TextView
import android.widget.Toast
import dev.openwispr.R
import dev.openwispr.audio.AudioRecorder
import dev.openwispr.core.AudioClip
import dev.openwispr.core.CleanupException
import dev.openwispr.core.NoticeKind
import dev.openwispr.core.Pipeline
import dev.openwispr.core.PipelineEvent
import dev.openwispr.core.PipelineResult
import dev.openwispr.core.ProviderFactory
import dev.openwispr.core.Settings
import dev.openwispr.core.SttEngine
import dev.openwispr.core.SttException
import dev.openwispr.core.TranscribeOptions
import dev.openwispr.core.Transcriber
import dev.openwispr.data.HistoryStore
import dev.openwispr.data.ModelManager
import dev.openwispr.data.SecretStore
import dev.openwispr.data.SettingsRepository
import dev.openwispr.whisper.WhisperContext
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.MainScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.OkHttpClient

private const val TAG = "DictationIme"

class DictationImeService : InputMethodService() {
  /** Main-thread scope for the controller and the view. Cancelled in [onDestroy]. */
  private val scope = MainScope()

  /** Model load/release. Not cancelled in [onDestroy], so the release always completes. */
  private val modelScope = CoroutineScope(SupervisorJob() + Dispatchers.Default)

  private lateinit var recorder: AudioRecorder
  private lateinit var localModel: LocalModel
  private lateinit var controller: ImeController
  private lateinit var settingsRepository: SettingsRepository
  private lateinit var secrets: SecretStore
  private lateinit var models: ModelManager

  /** Shared by the cloud STT and LLM cleanup clients. */
  private val httpClient: OkHttpClient by lazy { OkHttpClient() }

  private var views: Views? = null
  private val micGranted = MutableStateFlow(false)

  /** The field that has input, or null. */
  private var field: FieldTarget? = null
  private var lastFieldId = 0
  private var activeFieldId = NO_FIELD
  private var modelRequested = false

  override fun onCreate() {
    super.onCreate()
    settingsRepository = SettingsRepository.get(this)
    secrets = SecretStore(this)
    models = ModelManager(File(filesDir, MODELS_DIR), httpClient)
    recorder = AudioRecorder(this, maxDurationSeconds = { settings().maxRecordingSeconds })
    localModel = LocalModel(modelScope) { models.fileFor(settings().stt.localModel) }
    controller = ImeController(
      recorder = recorder,
      pipeline = { clip, s -> process(clip, s) },
      clipboard = { text -> copyToClipboard(text) },
      toaster = { message -> Toast.makeText(this, message, Toast.LENGTH_SHORT).show() },
      history = HistoryStore(File(filesDir, HistoryStore.FILE_NAME), settings = { settings().history }),
      settings = ::settings,
      scope = scope,
    )
    micGranted.value = hasMicPermission()
    scope.launch {
      combine(controller.state, controller.micEnabled, micGranted) { state, enabled, granted ->
        ViewState(state, enabled, granted)
      }.collect { render(it) }
    }
  }

  override fun onDestroy() {
    controller.release()
    recorder.cancel()
    scope.cancel()
    localModel.close()
    views = null
    super.onDestroy()
  }

  // --- Input view ------------------------------------------------------------

  @SuppressLint("InflateParams") // An IME input view has no parent to inflate into.
  override fun onCreateInputView(): View {
    val root = layoutInflater.inflate(R.layout.ime_view, null)
    val bound = Views(root)
    bind(bound)
    views = bound
    render(ViewState(controller.state.value, controller.micEnabled.value, micGranted.value))
    return root
  }

  /** A dictation keyboard has no use for the landscape fullscreen editor. */
  override fun onEvaluateFullscreenMode(): Boolean = false

  // --- Field tracking --------------------------------------------------------

  override fun onStartInput(attribute: EditorInfo?, restarting: Boolean) {
    super.onStartInput(attribute, restarting)
    // A restart is the same field with a fresh connection, so a dictation in
    // progress keeps its target; anything else is a new field.
    val target = when {
      currentInputConnection == null -> null
      restarting && field?.isAlive() == true -> field
      else -> FieldTarget(++lastFieldId)
    }
    field = target
    activeFieldId = target?.id ?: NO_FIELD
    controller.onStartInput(target, attribute?.snapshot())
  }

  override fun onFinishInput() {
    field = null
    activeFieldId = NO_FIELD
    controller.onFinishInput()
    super.onFinishInput()
  }

  override fun onStartInputView(info: EditorInfo?, restarting: Boolean) {
    super.onStartInputView(info, restarting)
    micGranted.value = hasMicPermission()
    // Re-attach the field: the controller doesn't know the view was hidden and shown again.
    controller.onStartInput(field, info?.snapshot())
    preloadModelOnce()
  }

  override fun onFinishInputView(finishingInput: Boolean) {
    // The keyboard is going away: never keep the mic open behind it. A
    // second tap stops and transcribes into the field if it is still there;
    // if input finishes too (onFinishInput follows), the text goes to the clipboard.
    if (controller.state.value is ImeState.Recording) {
      Log.i(TAG, "input view hidden while recording; stopping")
      controller.onMicDown()
      controller.onMicUp()
    }
    super.onFinishInputView(finishingInput)
  }

  /** [TextTarget] over the current InputConnection, valid while its field has input. */
  private inner class FieldTarget(val id: Int) : TextTarget {
    override fun commit(text: String): Boolean {
      if (!isAlive()) return false
      return currentInputConnection?.commitText(text, 1) == true
    }

    override fun isAlive(): Boolean = id == activeFieldId && currentInputConnection != null
  }

  // --- Keys ------------------------------------------------------------------

  private fun onSpace() {
    currentInputConnection?.commitText(" ", 1)
  }

  private fun onBackspace() {
    val ic = currentInputConnection ?: return
    if (currentInputEditorInfo?.inputType == InputType.TYPE_NULL) {
      // Raw key fields (terminals) don't implement text editing calls.
      sendDownUpKeyEvents(KeyEvent.KEYCODE_DEL)
      return
    }
    if (!ic.getSelectedText(0).isNullOrEmpty()) {
      ic.commitText("", 1)
    } else {
      // Code points, so an emoji or surrogate pair is never split.
      ic.deleteSurroundingTextInCodePoints(1, 0)
    }
  }

  private fun onEnter() {
    val ic = currentInputConnection ?: return
    val options = currentInputEditorInfo?.imeOptions ?: 0
    val action = options and EditorInfo.IME_MASK_ACTION
    val plainEnter = options and EditorInfo.IME_FLAG_NO_ENTER_ACTION != 0 ||
      action == EditorInfo.IME_ACTION_NONE ||
      action == EditorInfo.IME_ACTION_UNSPECIFIED
    if (plainEnter) sendDownUpKeyEvents(KeyEvent.KEYCODE_ENTER) else ic.performEditorAction(action)
  }

  private fun onSwitchKeyboard() {
    val switched = Build.VERSION.SDK_INT >= Build.VERSION_CODES.P && switchToPreviousInputMethod()
    if (!switched) showInputMethodPicker()
  }

  private fun showInputMethodPicker() {
    getSystemService(InputMethodManager::class.java)?.showInputMethodPicker()
  }

  /** Opens MainActivity so the user can grant RECORD_AUDIO (an IME can't request it). */
  private fun openMicPermission() {
    val intent = Intent()
      .setClassName(this, MAIN_ACTIVITY)
      .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
      .putExtra(EXTRA_REQUEST_MIC, true)
    try {
      startActivity(intent)
      requestHideSelf(0)
    } catch (e: ActivityNotFoundException) {
      Log.w(TAG, "couldn't open MainActivity", e)
      Toast.makeText(this, R.string.open_app_failed, Toast.LENGTH_SHORT).show()
    }
  }

  // --- View binding ----------------------------------------------------------

  private class Views(val root: View) {
    val status: TextView = root.findViewById(R.id.status)
    val mic: ImageButton = root.findViewById(R.id.mic)
    val grantMic: Button = root.findViewById(R.id.grant_mic)
    val switchKeyboard: ImageButton = root.findViewById(R.id.key_switch)
    val space: Button = root.findViewById(R.id.key_space)
    val backspace: ImageButton = root.findViewById(R.id.key_backspace)
    val enter: ImageButton = root.findViewById(R.id.key_enter)
  }

  private data class ViewState(val ime: ImeState, val micEnabled: Boolean, val micGranted: Boolean)

  private fun bind(v: Views) {
    bindMic(v.mic)
    v.grantMic.setOnClickListener { openMicPermission() }
    bindKey(v.switchKeyboard) { onSwitchKeyboard() }
    v.switchKeyboard.setOnLongClickListener {
      showInputMethodPicker()
      true
    }
    bindKey(v.space) { onSpace() }
    bindRepeatingKey(v.backspace) { onBackspace() }
    bindKey(v.enter) { onEnter() }

    val basePadding = v.root.paddingBottom
    v.root.setOnApplyWindowInsetsListener { view, insets ->
      val bottom = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
        insets.getInsets(WindowInsets.Type.navigationBars()).bottom
      } else {
        @Suppress("DEPRECATION")
        insets.systemWindowInsetBottom
      }
      view.setPadding(view.paddingLeft, view.paddingTop, view.paddingRight, basePadding + bottom)
      insets
    }
  }

  /**
   * Raw down/up go to the controller (tap vs hold is timed there). An
   * accessibility click (TalkBack double-tap) counts as a tap.
   */
  @SuppressLint("ClickableViewAccessibility") // Clicks are handled by the delegate below.
  private fun bindMic(mic: View) {
    mic.setOnTouchListener { view, event ->
      when (event.actionMasked) {
        MotionEvent.ACTION_DOWN -> {
          view.isPressed = true
          view.performHapticFeedback(HapticFeedbackConstants.VIRTUAL_KEY)
          controller.onMicDown()
        }
        MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
          view.isPressed = false
          controller.onMicUp()
        }
      }
      true
    }
    mic.accessibilityDelegate = object : View.AccessibilityDelegate() {
      override fun performAccessibilityAction(host: View, action: Int, args: Bundle?): Boolean {
        if (action != AccessibilityNodeInfo.ACTION_CLICK) return super.performAccessibilityAction(host, action, args)
        controller.onMicDown()
        controller.onMicUp()
        return true
      }
    }
  }

  private fun bindKey(key: View, action: () -> Unit) {
    key.setOnClickListener { view ->
      view.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
      action()
    }
  }

  /** Fires on down, then repeats while held. Accessibility clicks fire once. */
  @SuppressLint("ClickableViewAccessibility") // performClick is reached through the click listener.
  private fun bindRepeatingKey(key: View, action: () -> Unit) {
    val repeat = object : Runnable {
      override fun run() {
        action()
        key.postDelayed(this, KEY_REPEAT_INTERVAL_MS)
      }
    }
    key.setOnTouchListener { view, event ->
      when (event.actionMasked) {
        MotionEvent.ACTION_DOWN -> {
          view.isPressed = true
          view.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
          action()
          view.postDelayed(repeat, KEY_REPEAT_DELAY_MS)
        }
        MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
          view.isPressed = false
          view.removeCallbacks(repeat)
        }
      }
      true
    }
    key.setOnClickListener { action() }
  }

  private fun render(state: ViewState) {
    val v = views ?: return
    val recording = state.ime is ImeState.Recording
    v.mic.visibility = if (state.micGranted) View.VISIBLE else View.INVISIBLE
    v.grantMic.visibility = if (state.micGranted) View.GONE else View.VISIBLE
    v.mic.isEnabled = state.micEnabled
    v.mic.isActivated = recording
    v.mic.contentDescription = getString(if (recording) R.string.mic_stop else R.string.mic_start)
    v.status.text = when {
      !state.micGranted -> getString(R.string.status_mic_permission)
      !state.micEnabled -> ImeController.PASSWORD_HINT
      else -> when (val ime = state.ime) {
        ImeState.Idle -> getString(R.string.status_idle)
        is ImeState.Recording ->
          getString(if (ime.handsFree) R.string.status_recording_hands_free else R.string.status_recording_hold)
        ImeState.Transcribing -> getString(R.string.status_transcribing)
        is ImeState.Error -> ime.message
      }
    }
  }

  // --- Adapters --------------------------------------------------------------

  private fun copyToClipboard(text: String) {
    val clipboard = getSystemService(ClipboardManager::class.java)
      ?: throw IllegalStateException("no clipboard service")
    clipboard.setPrimaryClip(ClipData.newPlainText(getString(R.string.clip_label), text))
  }

  private fun hasMicPermission(): Boolean =
    checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED

  /** The stored settings (the defaults until DataStore has loaded, which is near-instant). */
  private fun settings(): Settings = settingsRepository.current

  /**
   * Runs one dictation through a [Pipeline] built for [settings], with the API
   * keys read from the Keystore now, so changed settings and keys apply to the
   * next dictation.
   *
   * - Cloud engine without an OpenAI key: fails with the "add a key" message.
   * - Cloud engine: the local model is the fallback when it is installed.
   * - LLM cleanup without the provider's key: the rules text, plus a notice.
   */
  private suspend fun process(clip: AudioClip, settings: Settings): PipelineResult {
    val keys = withContext(Dispatchers.IO) { secrets.apiKeys() }
    val factory = ProviderFactory(httpClient, keys)
    val onEvent: (PipelineEvent) -> Unit = { controller.onPipelineEvent(it) }

    val cloud = try {
      factory.transcriber(settings)
    } catch (e: SttException) {
      Log.w(TAG, "cloud transcription unavailable (${e.javaClass.simpleName})")
      onEvent(PipelineEvent.Failed(e.message.orEmpty()))
      return PipelineResult.Failed(e)
    }
    val cleaner = try {
      factory.cleaner(settings)
    } catch (e: CleanupException) {
      Log.w(TAG, "llm cleanup unavailable (${e.javaClass.simpleName}); using the rules text")
      onEvent(PipelineEvent.Notice(NoticeKind.CLEANUP_FALLBACK, e.message.orEmpty()))
      null
    }
    val fallback = localModel.takeIf { cloud != null && models.isInstalled(settings.stt.localModel) }
    return Pipeline(
      transcriber = cloud ?: localModel,
      localFallback = fallback,
      cleaner = cleaner,
      onEvent = onEvent,
    ).process(clip, settings)
  }

  /** Starts loading the local model the first time the keyboard is shown. */
  private fun preloadModelOnce() {
    if (modelRequested) return
    modelRequested = true
    if (settings().stt.engine == SttEngine.LOCAL) localModel.preload()
  }

  companion object {
    /** Launcher/onboarding Activity (8-6). Referenced by name so the IME builds without it. */
    const val MAIN_ACTIVITY: String = "dev.openwispr.MainActivity"

    /** Boolean extra: MainActivity should ask for RECORD_AUDIO right away. */
    const val EXTRA_REQUEST_MIC: String = "dev.openwispr.extra.REQUEST_MIC"

    const val MODELS_DIR: String = "models"

    private const val NO_FIELD = 0
    private const val KEY_REPEAT_DELAY_MS = 400L
    private const val KEY_REPEAT_INTERVAL_MS = 50L

    private fun EditorInfo.snapshot(): EditorSnapshot = EditorSnapshot(inputType, imeOptions)
  }
}

/**
 * The local whisper model, loaded on first use and kept warm. A failed load
 * (e.g. the model isn't downloaded yet) is retried on the next use; a changed
 * model path loads the new model and releases the old one.
 */
private class LocalModel(
  private val scope: CoroutineScope,
  private val modelFile: () -> File,
) : Transcriber {
  private var loading: Deferred<WhisperContext>? = null
  private var loadingPath: String? = null

  /** Starts loading in the background, if not loaded already. */
  fun preload() {
    current()
  }

  override suspend fun transcribe(clip: AudioClip, options: TranscribeOptions): String =
    current().await().transcribe(clip, options)

  /** Releases the model once any load or transcription in progress is done. */
  @Synchronized
  fun close() {
    loading?.let(::releaseLater)
    loading = null
    loadingPath = null
  }

  @Synchronized
  private fun current(): Deferred<WhisperContext> {
    val path = modelFile().path
    val existing = loading
    // A failed async is "cancelled"; it is dropped and retried.
    if (existing != null && path == loadingPath && !existing.isCancelled) return existing
    if (existing != null && path != loadingPath) releaseLater(existing)
    loadingPath = path
    return scope.async { WhisperContext.load(path) }.also { loading = it }
  }

  private fun releaseLater(model: Deferred<WhisperContext>) {
    scope.launch {
      val context = try {
        model.await()
      } catch (e: Exception) {
        return@launch
      }
      context.release()
      Log.i(TAG, "released the speech model")
    }
  }
}
