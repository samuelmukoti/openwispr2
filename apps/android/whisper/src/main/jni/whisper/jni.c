// JNI bridge to whisper.cpp for dev.openwispr.whisper.WhisperLib. Based on
// whisper.cpp examples/whisper.android/lib/src/main/jni/whisper/jni.c.
//
// Strings cross the boundary as standard UTF-8 through java.lang.String
// (getBytes / String(byte[], UTF-8)), not GetStringUTFChars/NewStringUTF:
// those use Modified UTF-8, which mangles emoji in the prompt, and
// NewStringUTF aborts the process (CheckJNI) on the invalid UTF-8 that whisper
// can produce when a multi-byte character is split across tokens.
//
// No transcript or prompt text is ever logged.

#include <jni.h>
#include <android/log.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include "whisper.h"
#include "ggml.h"

#define UNUSED(x) (void)(x)
#define TAG "whisper"

#define LOGI(...) __android_log_print(ANDROID_LOG_INFO, TAG, __VA_ARGS__)
#define LOGW(...) __android_log_print(ANDROID_LOG_WARN, TAG, __VA_ARGS__)

// Priority of the last message, for GGML_LOG_LEVEL_CONT continuations.
// ANDROID_LOG_SILENT means it was dropped.
static int last_log_priority = ANDROID_LOG_SILENT;

// Routes whisper.cpp and ggml logs to logcat. Debug output is dropped.
static void log_callback(enum ggml_log_level level, const char *text, void *user_data) {
    UNUSED(user_data);
    int priority;
    switch (level) {
        case GGML_LOG_LEVEL_ERROR: priority = ANDROID_LOG_ERROR; break;
        case GGML_LOG_LEVEL_WARN:  priority = ANDROID_LOG_WARN;  break;
        case GGML_LOG_LEVEL_INFO:  priority = ANDROID_LOG_INFO;  break;
        case GGML_LOG_LEVEL_CONT:  priority = last_log_priority; break;
        default:                   priority = ANDROID_LOG_SILENT; break;
    }
    last_log_priority = priority;
    if (priority != ANDROID_LOG_SILENT) {
        __android_log_write(priority, TAG, text);
    }
}

JNIEXPORT jint JNICALL JNI_OnLoad(JavaVM *vm, void *reserved) {
    UNUSED(vm);
    UNUSED(reserved);
    whisper_log_set(log_callback, NULL);
    return JNI_VERSION_1_6;
}

static void throw_new(JNIEnv *env, const char *class_name, const char *message) {
    jclass cls = (*env)->FindClass(env, class_name);
    if (cls != NULL) {
        (*env)->ThrowNew(env, cls, message);
        (*env)->DeleteLocalRef(env, cls);
    }
}

// The UTF-8 bytes of `str` as a NUL-terminated, malloc'd C string. NULL with
// *failed = 0 when `str` is null; NULL with *failed = 1 (and a pending Java
// exception) on failure.
static char *utf8_from_jstring(JNIEnv *env, jstring str, int *failed) {
    *failed = 0;
    if (str == NULL) {
        return NULL;
    }
    *failed = 1;

    jclass string_class = (*env)->FindClass(env, "java/lang/String");
    if (string_class == NULL) {
        return NULL;
    }
    jmethodID get_bytes = (*env)->GetMethodID(env, string_class, "getBytes", "(Ljava/lang/String;)[B");
    (*env)->DeleteLocalRef(env, string_class);
    if (get_bytes == NULL) {
        return NULL;
    }
    jstring charset = (*env)->NewStringUTF(env, "UTF-8");
    if (charset == NULL) {
        return NULL;
    }
    jbyteArray bytes = (jbyteArray) (*env)->CallObjectMethod(env, str, get_bytes, charset);
    (*env)->DeleteLocalRef(env, charset);
    if ((*env)->ExceptionCheck(env) || bytes == NULL) {
        return NULL;
    }

    const jsize length = (*env)->GetArrayLength(env, bytes);
    char *result = malloc((size_t) length + 1);
    if (result == NULL) {
        (*env)->DeleteLocalRef(env, bytes);
        throw_new(env, "java/lang/OutOfMemoryError", "utf8_from_jstring");
        return NULL;
    }
    (*env)->GetByteArrayRegion(env, bytes, 0, length, (jbyte *) result);
    (*env)->DeleteLocalRef(env, bytes);
    result[length] = '\0';

    *failed = 0;
    return result;
}

// A java.lang.String decoded from `length` bytes of UTF-8. Malformed input is
// replaced, never rejected. NULL (with a pending Java exception) on failure.
static jstring jstring_from_utf8(JNIEnv *env, const char *data, size_t length) {
    if (length > INT32_MAX) {
        throw_new(env, "java/lang/OutOfMemoryError", "transcript too long");
        return NULL;
    }
    jbyteArray bytes = (*env)->NewByteArray(env, (jsize) length);
    if (bytes == NULL) {
        return NULL;
    }
    (*env)->SetByteArrayRegion(env, bytes, 0, (jsize) length, (const jbyte *) data);

    jclass string_class = (*env)->FindClass(env, "java/lang/String");
    if (string_class == NULL) {
        (*env)->DeleteLocalRef(env, bytes);
        return NULL;
    }
    jmethodID ctor = (*env)->GetMethodID(env, string_class, "<init>", "([BLjava/lang/String;)V");
    jstring charset = ctor != NULL ? (*env)->NewStringUTF(env, "UTF-8") : NULL;
    jstring result = NULL;
    if (charset != NULL) {
        result = (jstring) (*env)->NewObject(env, string_class, ctor, bytes, charset);
        (*env)->DeleteLocalRef(env, charset);
    }
    (*env)->DeleteLocalRef(env, string_class);
    (*env)->DeleteLocalRef(env, bytes);
    return result;
}

JNIEXPORT jlong JNICALL
Java_dev_openwispr_whisper_WhisperLib_initContext(
        JNIEnv *env, jobject thiz, jstring model_path_str) {
    UNUSED(thiz);
    if (model_path_str == NULL) {
        throw_new(env, "java/lang/NullPointerException", "modelPath");
        return 0;
    }
    // A filesystem path: Modified UTF-8 is what the platform uses for paths.
    const char *model_path = (*env)->GetStringUTFChars(env, model_path_str, NULL);
    if (model_path == NULL) {
        return 0;
    }
    struct whisper_context_params cparams = whisper_context_default_params();
    struct whisper_context *context = whisper_init_from_file_with_params(model_path, cparams);
    (*env)->ReleaseStringUTFChars(env, model_path_str, model_path);
    if (context == NULL) {
        LOGW("whisper_init_from_file_with_params failed");
    }
    return (jlong) (intptr_t) context;
}

JNIEXPORT void JNICALL
Java_dev_openwispr_whisper_WhisperLib_freeContext(
        JNIEnv *env, jobject thiz, jlong context_ptr) {
    UNUSED(env);
    UNUSED(thiz);
    struct whisper_context *context = (struct whisper_context *) (intptr_t) context_ptr;
    if (context != NULL) {
        whisper_free(context);
    }
}

// Runs whisper_full on 16 kHz mono samples and returns the concatenated
// segment text (untrimmed). `language` is an ISO-639-1 code, or null to
// auto-detect. `prompt` is the initial prompt, or null.
//
// Returns null if whisper_full fails. Throws IllegalArgumentException for an
// unknown language code.
JNIEXPORT jstring JNICALL
Java_dev_openwispr_whisper_WhisperLib_fullTranscribe(
        JNIEnv *env, jobject thiz, jlong context_ptr, jfloatArray audio_data,
        jstring language_str, jstring prompt_str, jint num_threads) {
    UNUSED(thiz);
    struct whisper_context *context = (struct whisper_context *) (intptr_t) context_ptr;
    if (context == NULL) {
        throw_new(env, "java/lang/IllegalStateException", "the whisper context was released");
        return NULL;
    }
    if (audio_data == NULL) {
        throw_new(env, "java/lang/NullPointerException", "audioData");
        return NULL;
    }

    int failed = 0;
    char *language = utf8_from_jstring(env, language_str, &failed);
    if (failed) {
        return NULL;
    }
    if (language != NULL && whisper_lang_id(language) < 0) {
        free(language);
        throw_new(env, "java/lang/IllegalArgumentException", "unsupported language code");
        return NULL;
    }
    char *prompt = utf8_from_jstring(env, prompt_str, &failed);
    if (failed) {
        free(language);
        return NULL;
    }

    // Mirrors the desktop engine (apps/desktop/src-tauri/src/stt_local.rs).
    struct whisper_full_params params = whisper_full_default_params(WHISPER_SAMPLING_GREEDY);
    params.n_threads = num_threads > 0 ? num_threads : 1;
    params.translate = false;
    params.language = language; // NULL auto-detects.
    params.initial_prompt = (prompt != NULL && prompt[0] != '\0') ? prompt : NULL;
    // Each dictation stands alone: don't feed the previous text back in.
    params.no_context = true;
    params.no_timestamps = true;
    params.single_segment = false;
    // Fewer "[Music]"/blank hallucinations. Post-processing strips the rest.
    params.suppress_blank = true;
    params.suppress_nst = true;
    // whisper.cpp would otherwise print the transcript.
    params.print_special = false;
    params.print_progress = false;
    params.print_realtime = false;
    params.print_timestamps = false;

    jfloat *samples = (*env)->GetFloatArrayElements(env, audio_data, NULL);
    if (samples == NULL) {
        free(language);
        free(prompt);
        return NULL;
    }
    const jsize n_samples = (*env)->GetArrayLength(env, audio_data);

    whisper_reset_timings(context);
    const int status = whisper_full(context, params, samples, n_samples);
    (*env)->ReleaseFloatArrayElements(env, audio_data, samples, JNI_ABORT);
    free(language);
    free(prompt);

    if (status != 0) {
        LOGW("whisper_full failed (%d)", status);
        return NULL;
    }
    whisper_print_timings(context);

    // Concatenate the segments as raw bytes first, so a character split
    // across segments is rejoined before decoding.
    const int n_segments = whisper_full_n_segments(context);
    size_t total = 0;
    for (int i = 0; i < n_segments; i++) {
        const char *text = whisper_full_get_segment_text(context, i);
        if (text != NULL) {
            total += strlen(text);
        }
    }
    char *buffer = malloc(total + 1);
    if (buffer == NULL) {
        throw_new(env, "java/lang/OutOfMemoryError", "fullTranscribe");
        return NULL;
    }
    size_t offset = 0;
    for (int i = 0; i < n_segments; i++) {
        const char *text = whisper_full_get_segment_text(context, i);
        if (text != NULL) {
            const size_t length = strlen(text);
            memcpy(buffer + offset, text, length);
            offset += length;
        }
    }
    buffer[offset] = '\0';

    jstring result = jstring_from_utf8(env, buffer, offset);
    free(buffer);
    return result;
}

JNIEXPORT jstring JNICALL
Java_dev_openwispr_whisper_WhisperLib_getSystemInfo(JNIEnv *env, jobject thiz) {
    UNUSED(thiz);
    const char *info = whisper_print_system_info();
    return jstring_from_utf8(env, info, strlen(info));
}
