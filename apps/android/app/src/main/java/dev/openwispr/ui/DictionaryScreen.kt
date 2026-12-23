// The Dictionary tab: vocabulary (preferred spellings, passed to speech
// recognition and AI cleanup) and replacement rules (whole-phrase,
// case-insensitive, applied after cleanup). Both are stored in
// `settings.dictionary`.

package dev.openwispr.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import dev.openwispr.core.Replacement
import dev.openwispr.core.Settings

@Composable
fun DictionaryScreen(settings: Settings, editor: SettingsEditor, showMessage: (String) -> Unit) {
  val dictionary = settings.dictionary

  ScreenColumn {
    SectionHeader("Vocabulary")
    Text(
      "Names and terms to spell exactly, e.g. product names. The most recent terms are kept when the list " +
        "is too long for the speech model.",
      style = MaterialTheme.typography.bodySmall,
    )
    var term by rememberSaveable { mutableStateOf("") }
    val addTerm = {
      val trimmed = term.trim()
      when {
        trimmed.isEmpty() -> Unit
        dictionary.vocabulary.any { it.equals(trimmed, ignoreCase = true) } ->
          showMessage("\"$trimmed\" is already in the vocabulary.")
        else -> {
          editor.update { it.copy(dictionary = it.dictionary.copy(vocabulary = it.dictionary.vocabulary + trimmed)) }
          term = ""
        }
      }
    }
    Row(verticalAlignment = Alignment.CenterVertically) {
      OutlinedTextField(
        value = term,
        onValueChange = { term = it },
        label = { Text("New term") },
        singleLine = true,
        keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Done),
        keyboardActions = KeyboardActions(onDone = { addTerm() }),
        modifier = Modifier.weight(1f),
      )
      TextButton(onClick = addTerm, enabled = term.isNotBlank()) { Text("Add") }
    }
    if (dictionary.vocabulary.isEmpty()) {
      EmptyNote("No terms yet.")
    }
    dictionary.vocabulary.forEachIndexed { index, word ->
      ListRow(text = word) {
        editor.update { s ->
          // By position, so a duplicate stored by another client removes only this one.
          val vocabulary = s.dictionary.vocabulary
          val updated = if (vocabulary.getOrNull(index) == word) {
            vocabulary.filterIndexed { i, _ -> i != index }
          } else {
            vocabulary - word
          }
          s.copy(dictionary = s.dictionary.copy(vocabulary = updated))
        }
      }
    }

    SectionHeader("Replacements")
    Text(
      "Replace a word or phrase wherever it is dictated, ignoring case. For example \"open whisper\" → " +
        "\"OpenWispr\".",
      style = MaterialTheme.typography.bodySmall,
    )
    var from by rememberSaveable { mutableStateOf("") }
    var to by rememberSaveable { mutableStateOf("") }
    val addReplacement = {
      val f = from.trim()
      val t = to.trim()
      when {
        f.isEmpty() -> Unit
        dictionary.replacements.any { it.from.trim().equals(f, ignoreCase = true) } ->
          showMessage("There is already a replacement for \"$f\".")
        else -> {
          editor.update {
            it.copy(dictionary = it.dictionary.copy(replacements = it.dictionary.replacements + Replacement(f, t)))
          }
          from = ""
          to = ""
        }
      }
    }
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
      OutlinedTextField(
        value = from,
        onValueChange = { from = it },
        label = { Text("When I say") },
        singleLine = true,
        keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Next),
        modifier = Modifier.fillMaxWidth(),
      )
      Row(verticalAlignment = Alignment.CenterVertically) {
        OutlinedTextField(
          value = to,
          onValueChange = { to = it },
          label = { Text("Write") },
          singleLine = true,
          keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, imeAction = ImeAction.Done),
          keyboardActions = KeyboardActions(onDone = { addReplacement() }),
          modifier = Modifier.weight(1f),
        )
        Button(onClick = addReplacement, enabled = from.isNotBlank(), modifier = Modifier.padding(start = 8.dp)) {
          Text("Add")
        }
      }
    }
    if (dictionary.replacements.isEmpty()) {
      EmptyNote("No replacements yet.")
    }
    dictionary.replacements.forEachIndexed { index, rule ->
      ListRow(text = "${rule.from} → ${rule.to.ifEmpty { "(remove)" }}") {
        editor.update { s ->
          val rules = s.dictionary.replacements
          val updated = if (rules.getOrNull(index) == rule) rules.filterIndexed { i, _ -> i != index } else rules - rule
          s.copy(dictionary = s.dictionary.copy(replacements = updated))
        }
      }
    }
  }
}

@Composable
private fun ListRow(text: String, onRemove: () -> Unit) {
  Column {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
      Text(text, style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f))
      TextButton(onClick = onRemove) { Text("Remove") }
    }
    HorizontalDivider()
  }
}

@Composable
internal fun EmptyNote(text: String) {
  Text(text, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.outline)
}
