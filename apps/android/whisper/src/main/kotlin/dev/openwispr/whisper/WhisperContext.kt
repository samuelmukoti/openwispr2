// On-device speech-to-text with whisper.cpp through JNI, behind the :core
// [Transcriber] port. Based on whisper.cpp examples/whisper.android
// (LibWhisper.kt, WhisperCpuConfig.kt).
//
// - The native library variant is chosen once, at first use: the fp16 build
//   on ARMv8.2 CPUs, the vfpv4 build on 32-bit ARM CPUs that have it, otherwise
//   the baseline build.
// - A whisper context must not be used from two threads at once, so calls are
//   serialised by a Mutex and decoding runs on Dispatchers.Default.
// - No transcript or prompt text is logged.

package dev.openwispr.whisper

import android.os.Build
import android.os.Process
import android.util.Log
import dev.openwispr.core.AudioClip
import dev.openwispr.core.AudioDsp
import dev.openwispr.core.Providers
import dev.openwispr.core.SttException
import dev.openwispr.core.TranscribeOptions
import dev.openwispr.core.Transcriber
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext

private const val LOG_TAG = "WhisperContext"

/**
 * A loaded whisper.cpp model. Create one with [load], keep it warm between
 * dictations, and call [release] when it is no longer needed (the native
 * memory is not freed by the garbage collector).
 */
class WhisperContext private constructor(contextPtr: Long) : Transcriber {
  private val mutex = Mutex()

  /** The native `whisper_context*`; 0 once released. Written only under [mutex]. */
  @Volatile
  private var ptr: Long = contextPtr

  /** True once [release] has run. */
  val isReleased: Boolean
    get() = ptr == 0L

  /**
   * Transcribes 16 kHz mono [samples] in `[-1.0, 1.0]`.
   *
   * @param language ISO-639-1 code, or `null`/`"auto"`/blank to auto-detect.
   * @param prompt initial prompt (the dictionary vocabulary), or `null`.
   * @return the trimmed transcript; empty when whisper produced no text.
   * @throws SttException.Engine if the context was released, the language is
   *   unknown, or whisper.cpp fails.
   */
  suspend fun transcribe(samples: FloatArray, language: String?, prompt: String?): String {
    val lang = Providers.languageCode(language)?.lowercase()?.takeUnless { '\u0000' in it }
    val initialPrompt = prompt?.replace("\u0000", "")?.takeUnless { it.isBlank() }
    return mutex.withLock {
      withContext(Dispatchers.Default) {
        val context = ptr
        if (context == 0L) throw SttException.Engine("the speech model was unloaded")
        val text = try {
          WhisperLib.fullTranscribe(context, samples, lang, initialPrompt, threadCount)
        } catch (e: IllegalArgumentException) {
          throw SttException.Engine("unsupported language \"$lang\"", e)
        } ?: throw SttException.Engine("whisper.cpp couldn't transcribe the audio")
        text.trim()
      }
    }
  }

  /**
   * [Transcriber] entry point. An empty clip is [SttException.NoSpeech]; a
   * clip that isn't 16 kHz is [SttException.Engine].
   */
  override suspend fun transcribe(clip: AudioClip, options: TranscribeOptions): String {
    if (clip.samples.isEmpty()) throw SttException.NoSpeech()
    if (clip.sampleRate != AudioDsp.SAMPLE_RATE) {
      throw SttException.Engine("expected ${AudioDsp.SAMPLE_RATE} Hz audio, got ${clip.sampleRate} Hz")
    }
    return transcribe(clip.samples, options.language, options.prompt)
  }

  /**
   * Frees the native model. Waits for a running transcription to finish.
   * Safe to call more than once; later [transcribe] calls fail.
   */
  suspend fun release() {
    mutex.withLock {
      val context = ptr
      if (context != 0L) {
        ptr = 0L
        withContext(Dispatchers.Default) { WhisperLib.freeContext(context) }
      }
    }
  }

  override fun toString(): String = "WhisperContext(released=$isReleased)"

  companion object {
    /**
     * Loads the GGML model at [modelPath] on [Dispatchers.IO].
     *
     * @throws SttException.ModelNotInstalled if the file doesn't exist.
     * @throws SttException.Engine if the native library or the model can't be loaded.
     */
    suspend fun load(modelPath: String): WhisperContext = withContext(Dispatchers.IO) {
      if (!File(modelPath).isFile) throw SttException.ModelNotInstalled()
      val context = try {
        WhisperLib.initContext(modelPath)
      } catch (e: LinkageError) {
        // UnsatisfiedLinkError, or the WhisperLib initializer failing.
        throw SttException.Engine("the speech engine couldn't be loaded on this device", e)
      }
      if (context == 0L) throw SttException.Engine("couldn't load the speech model (is the file corrupt?)")
      Log.i(LOG_TAG, "Loaded the speech model with lib${WhisperLib.libraryName}.so")
      WhisperContext(context)
    }

    /** whisper.cpp's build and CPU feature summary, for diagnostics. */
    fun systemInfo(): String = WhisperLib.getSystemInfo()

    /** Decoder threads, chosen once. */
    private val threadCount: Int by lazy { CpuInfo.preferredThreadCount() }
  }
}

/** The JNI functions in `jni.c`. Loading the object loads the best native variant. */
internal object WhisperLib {
  /** The loaded library, e.g. `whisper_v8fp16_va`. */
  val libraryName: String = loadBestLibrary()

  external fun initContext(modelPath: String): Long

  external fun freeContext(contextPtr: Long)

  /** Concatenated segment text, or `null` if whisper_full failed. */
  external fun fullTranscribe(
    contextPtr: Long,
    audioData: FloatArray,
    language: String?,
    prompt: String?,
    numThreads: Int,
  ): String?

  external fun getSystemInfo(): String

  private fun loadBestLibrary(): String {
    val candidates = CpuInfo.libraryCandidates()
    var lastError: UnsatisfiedLinkError? = null
    for (name in candidates) {
      try {
        System.loadLibrary(name)
        Log.i(LOG_TAG, "Loaded lib$name.so")
        return name
      } catch (e: UnsatisfiedLinkError) {
        Log.w(LOG_TAG, "Couldn't load lib$name.so", e)
        lastError = e
      }
    }
    throw lastError ?: UnsatisfiedLinkError("no whisper library for this device")
  }
}

/** CPU feature and core detection from `/proc/cpuinfo` and sysfs. */
private object CpuInfo {
  /** Upper bound for decoder threads, as on desktop. More rarely helps. */
  private const val MAX_THREADS = 8

  /** Library names to try, best first. The baseline `whisper` is always last. */
  fun libraryCandidates(): List<String> {
    val abi = processAbi()
    // A variant is only safe if every core supports it: a thread may run on any core.
    val features = commonFeatures()
    Log.d(LOG_TAG, "Process ABI: $abi")
    return buildList {
      when (abi) {
        // fphp/asimdhp: scalar and vector half-precision arithmetic (ARMv8.2-A FP16).
        "arm64-v8a" -> if ("fphp" in features && "asimdhp" in features) add("whisper_v8fp16_va")
        // A 32-bit process on an ARMv8 kernel may see the AArch64 feature names;
        // every ARMv8 CPU has VFPv4 in AArch32.
        "armeabi-v7a" -> if ("vfpv4" in features || "asimd" in features) add("whisper_vfpv4")
      }
      add("whisper")
    }
  }

  /**
   * Threads for whisper_full: the high-performance cores (those faster than
   * the slowest cluster), or every core on a homogeneous CPU, clamped to
   * 2..[MAX_THREADS] (and never more than the cores available).
   */
  fun preferredThreadCount(): Int {
    val available = Runtime.getRuntime().availableProcessors().coerceAtLeast(1)
    val highPerf = highPerfCoreCount() ?: available
    val upper = minOf(available, MAX_THREADS).coerceAtLeast(2)
    return highPerf.coerceIn(2, upper).also { Log.d(LOG_TAG, "Using $it threads") }
  }

  private fun processAbi(): String? {
    val abis = if (Process.is64Bit()) Build.SUPPORTED_64_BIT_ABIS else Build.SUPPORTED_32_BIT_ABIS
    return abis.firstOrNull()
  }

  /** Features listed for every core, or an empty set if they can't be read. */
  private fun commonFeatures(): Set<String> = try {
    File("/proc/cpuinfo").useLines { lines ->
      lines
        .filter { it.startsWith("Features") }
        .map { it.substringAfter(':').trim().split(Regex("\\s+")).toSet() }
        .reduceOrNull { acc, set -> acc intersect set }
        .orEmpty()
    }
  } catch (e: Exception) {
    Log.w(LOG_TAG, "Couldn't read /proc/cpuinfo", e)
    emptySet()
  }

  /**
   * Cores whose max frequency is above the slowest cluster's, from sysfs.
   * `null` when the frequencies can't be read or all cores are alike.
   */
  private fun highPerfCoreCount(): Int? = try {
    val cpuDir = File("/sys/devices/system/cpu")
    val frequencies = cpuDir.listFiles { file -> file.name.matches(Regex("cpu[0-9]+")) }
      .orEmpty()
      .mapNotNull { File(it, "cpufreq/cpuinfo_max_freq").takeIf(File::canRead)?.readText()?.trim()?.toLongOrNull() }
    val min = frequencies.minOrNull()
    if (min == null) null else frequencies.count { it > min }.takeIf { it > 0 }
  } catch (e: Exception) {
    Log.d(LOG_TAG, "Couldn't read CPU frequencies", e)
    null
  }
}
