// The Settings tab (speech engine, language, cleanup) and the small building
// blocks the other tabs share: SettingsEditor, SavedTextField, RadioRow,
// SectionHeader and WarningCard.
//
// Every change goes through SettingsRepository.update, which validates and
// saves atomically. The IME reads SettingsRepository.current, so the next
// dictation picks the change up. Free-text fields edit a local draft and save
// with a button, so a slow round-trip through DataStore can't overwrite what
// the user is still typing.

package dev.openwispr.ui

import android.util.Log
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import dev.openwispr.core.CleanupMode
import dev.openwispr.core.CleanupProvider
import dev.openwispr.core.Settings
import dev.openwispr.core.SttEngine
import dev.openwispr.data.SettingsRepository
import java.io.IOException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/** Saves settings changes off the main thread and reports a failed save through [onError]. */
class SettingsEditor(
  private val repository: SettingsRepository,
  private val scope: CoroutineScope,
  private val onError: (String) -> Unit,
) {
  /** Applies [transform] to the stored settings. Edits run in call order (DataStore serializes them). */
  fun update(transform: (Settings) -> Settings) {
    scope.launch {
      try {
        repository.update(transform)
      } catch (e: IOException) {
        Log.w(TAG, "couldn't save the settings (${e.javaClass.simpleName})")
        onError("Couldn't save the settings. Check that the device has free space.")
      }
    }
  }

  private companion object {
    const val TAG = "SettingsEditor"
  }
}

@Composable
fun SettingsScreen(settings: Settings, editor: SettingsEditor) {
  val stt = settings.stt
  val cleanup = settings.cleanup
  val englishOnly = Settings.isEnglishOnlyModel(stt.localModel)

  ScreenColumn {
    SectionHeader("Speech to text")
    Column(Modifier.selectableGroup()) {
      RadioRow(
        label = "On device",
        description = "whisper.cpp with the model chosen on the Setup tab. Audio never leaves the phone.",
        selected = stt.engine == SttEngine.LOCAL,
        onSelect = { editor.update { it.copy(stt = it.stt.copy(engine = SttEngine.LOCAL)) } },
      )
      RadioRow(
        label = "Cloud (OpenAI)",
        description = "Sends the recording to OpenAI with your API key. Falls back to the on-device model " +
          "when it is installed.",
        selected = stt.engine == SttEngine.CLOUD,
        onSelect = { editor.update { it.copy(stt = it.stt.copy(engine = SttEngine.CLOUD)) } },
      )
    }

    SavedTextField(
      label = "Language",
      stored = stt.language,
      enabled = !englishOnly,
      supportingText = if (englishOnly) {
        "The model ${stt.localModel} is English-only, so the language is \"en\". " +
          "Pick a multilingual model on the Setup tab to change it."
      } else {
        "\"auto\" to detect it, or a two-letter code such as \"en\", \"de\" or \"fr\"."
      },
      normalize = { it.trim().lowercase() },
      validate = { if (it == AUTO_LANGUAGE || LANGUAGE_CODE.matches(it)) null else "Use \"auto\" or a code like \"en\"." },
      onSave = { value -> editor.update { it.copy(stt = it.stt.copy(language = value)) } },
    )

    SectionHeader("Cleanup")
    Column(Modifier.selectableGroup()) {
      RadioRow(
        label = "Raw",
        description = "Insert the transcript exactly as recognized.",
        selected = cleanup.mode == CleanupMode.RAW,
        onSelect = { editor.update { it.copy(cleanup = it.cleanup.copy(mode = CleanupMode.RAW)) } },
      )
      RadioRow(
        label = "Rules",
        description = "Remove filler words and fix spacing and capitalization, offline.",
        selected = cleanup.mode == CleanupMode.RULES,
        onSelect = { editor.update { it.copy(cleanup = it.cleanup.copy(mode = CleanupMode.RULES)) } },
      )
      RadioRow(
        label = "AI",
        description = "Rules, then a language model fixes punctuation and errors. Uses your API key; falls " +
          "back to the rules when it fails or is slow.",
        selected = cleanup.mode == CleanupMode.LLM,
        onSelect = { editor.update { it.copy(cleanup = it.cleanup.copy(mode = CleanupMode.LLM)) } },
      )
    }

    val llm = cleanup.mode == CleanupMode.LLM
    SectionHeader("AI cleanup provider")
    Column(Modifier.selectableGroup()) {
      RadioRow(
        label = "Anthropic",
        selected = cleanup.provider == CleanupProvider.ANTHROPIC,
        enabled = llm,
        onSelect = { editor.update { it.copy(cleanup = it.cleanup.copy(provider = CleanupProvider.ANTHROPIC)) } },
      )
      RadioRow(
        label = "OpenAI",
        selected = cleanup.provider == CleanupProvider.OPENAI,
        enabled = llm,
        onSelect = { editor.update { it.copy(cleanup = it.cleanup.copy(provider = CleanupProvider.OPENAI)) } },
      )
    }

    // Each provider has its own model field, so the draft is per provider.
    when (cleanup.provider) {
      CleanupProvider.ANTHROPIC -> SavedTextField(
        label = "Anthropic model",
        stored = cleanup.anthropicModel,
        enabled = llm,
        supportingText = "Default: ${Settings.DEFAULT_ANTHROPIC_MODEL}",
        normalize = String::trim,
        validate = { if (it.isEmpty()) "Enter a model ID." else null },
        onSave = { value -> editor.update { it.copy(cleanup = it.cleanup.copy(anthropicModel = value)) } },
      )
      CleanupProvider.OPENAI -> SavedTextField(
        label = "OpenAI model",
        stored = cleanup.openaiModel,
        enabled = llm,
        supportingText = "Default: ${Settings.DEFAULT_OPENAI_MODEL}",
        normalize = String::trim,
        validate = { if (it.isEmpty()) "Enter a model ID." else null },
        onSave = { value -> editor.update { it.copy(cleanup = it.cleanup.copy(openaiModel = value)) } },
      )
    }

    SavedTextField(
      label = "Timeout (ms)",
      stored = cleanup.timeoutMs.toString(),
      enabled = llm,
      supportingText = "After this long the rules output is used instead. " +
        "Default: ${Settings.DEFAULT_CLEANUP_TIMEOUT_MS}",
      keyboardType = KeyboardType.Number,
      normalize = String::trim,
      validate = { text ->
        val ms = text.toLongOrNull()
        if (ms == null || ms !in MIN_TIMEOUT_MS..MAX_TIMEOUT_MS) {
          "Enter a number from $MIN_TIMEOUT_MS to $MAX_TIMEOUT_MS."
        } else {
          null
        }
      },
      onSave = { value -> editor.update { it.copy(cleanup = it.cleanup.copy(timeoutMs = value.toLong())) } },
    )
  }
}

private const val AUTO_LANGUAGE = "auto"
private val LANGUAGE_CODE = Regex("[a-z]{2,3}")
private const val MIN_TIMEOUT_MS = 500L
private const val MAX_TIMEOUT_MS = 30_000L

/** A scrolling, padded column: the layout of every tab. */
@Composable
internal fun ScreenColumn(content: @Composable () -> Unit) {
  Column(
    Modifier
      .fillMaxSize()
      .verticalScroll(rememberScrollState())
      .padding(16.dp),
    verticalArrangement = Arrangement.spacedBy(8.dp),
  ) {
    content()
  }
}

@Composable
internal fun SectionHeader(text: String) {
  Text(
    text,
    style = MaterialTheme.typography.titleMedium,
    color = MaterialTheme.colorScheme.primary,
    modifier = Modifier.padding(top = 8.dp),
  )
}

/** A full-width radio option; put several inside a `Modifier.selectableGroup()`. */
@Composable
internal fun RadioRow(
  label: String,
  selected: Boolean,
  onSelect: () -> Unit,
  description: String? = null,
  enabled: Boolean = true,
) {
  Row(
    Modifier
      .fillMaxWidth()
      .selectable(selected = selected, enabled = enabled, role = Role.RadioButton, onClick = onSelect)
      .padding(vertical = 4.dp),
    verticalAlignment = Alignment.CenterVertically,
  ) {
    // The row handles the click, so the button itself doesn't.
    RadioButton(selected = selected, onClick = null, enabled = enabled)
    Spacer(Modifier.width(12.dp))
    Column {
      val color = if (enabled) MaterialTheme.colorScheme.onSurface else MaterialTheme.colorScheme.outline
      Text(label, style = MaterialTheme.typography.bodyLarge, color = color)
      if (description != null) {
        Text(description, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.outline)
      }
    }
  }
}

/**
 * A text setting edited as a local draft and saved with a button.
 *
 * The draft resets whenever [stored] changes (the first DataStore read, or
 * after a save), so it never shows a stale value.
 *
 * @param normalize applied before [validate] and [onSave].
 * @param validate returns an error message, or `null` if the value is OK.
 */
@Composable
internal fun SavedTextField(
  label: String,
  stored: String,
  onSave: (String) -> Unit,
  validate: (String) -> String?,
  modifier: Modifier = Modifier,
  supportingText: String? = null,
  enabled: Boolean = true,
  keyboardType: KeyboardType = KeyboardType.Text,
  normalize: (String) -> String = { it },
) {
  var draft by rememberSaveable(stored) { mutableStateOf(stored) }
  val value = normalize(draft)
  val error = validate(value)
  val changed = value != stored
  Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
    OutlinedTextField(
      value = draft,
      onValueChange = { draft = it },
      label = { Text(label) },
      enabled = enabled,
      singleLine = true,
      isError = changed && error != null,
      supportingText = when {
        changed && error != null -> ({ Text(error) })
        supportingText != null -> ({ Text(supportingText) })
        else -> null
      },
      keyboardOptions = KeyboardOptions(keyboardType = keyboardType, autoCorrectEnabled = false),
      modifier = Modifier.weight(1f),
    )
    TextButton(onClick = { onSave(value) }, enabled = enabled && changed && error == null) {
      Text("Save")
    }
  }
}

/** A prominent message, e.g. the settings load warning. */
@Composable
fun WarningCard(message: String, modifier: Modifier = Modifier) {
  Card(
    modifier = modifier,
    colors = CardDefaults.cardColors(
      containerColor = MaterialTheme.colorScheme.errorContainer,
      contentColor = MaterialTheme.colorScheme.onErrorContainer,
    ),
  ) {
    Text(message, Modifier.padding(16.dp), style = MaterialTheme.typography.bodyMedium)
  }
}
