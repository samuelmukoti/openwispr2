// The History tab: past dictations, newest first, with copy, delete, clear
// all, and the setting that turns history on and off. The list is re-read
// whenever the Activity resumes, because the keyboard appends entries while
// the user is in other apps. File IO runs on Dispatchers.IO.

package dev.openwispr.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.os.Build
import android.util.Log
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Card
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import dev.openwispr.R
import dev.openwispr.core.Settings
import dev.openwispr.data.HistoryStore
import dev.openwispr.ime.HistoryEntry
import dev.openwispr.ime.InsertOutcome
import java.io.IOException
import java.time.Instant
import java.time.ZoneId
import java.time.format.DateTimeFormatter
import java.time.format.FormatStyle
import java.util.Locale
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

@Composable
fun HistoryScreen(
  history: HistoryStore,
  settings: Settings,
  editor: SettingsEditor,
  showMessage: (String) -> Unit,
) {
  val context = LocalContext.current
  val scope = rememberCoroutineScope()
  // Bumped to re-read the file.
  var reloads by remember { mutableIntStateOf(0) }
  var confirmClear by remember { mutableStateOf(false) }

  LifecycleResumeEffect(Unit) {
    reloads++
    onPauseOrDispose { }
  }
  // null until the first read. Newest first.
  val entries by produceState<List<HistoryEntry>?>(initialValue = null, history, reloads) {
    value = try {
      withContext(Dispatchers.IO) { history.list().asReversed() }
    } catch (e: IOException) {
      Log.w(TAG, "couldn't read the history (${e.javaClass.simpleName})")
      showMessage("Couldn't read the history.")
      emptyList()
    }
  }

  /** Runs a blocking store operation on IO, then reloads. */
  fun modify(failure: String, action: () -> Unit) {
    scope.launch {
      try {
        withContext(Dispatchers.IO) { action() }
      } catch (e: IOException) {
        Log.w(TAG, "history update failed (${e.javaClass.simpleName})")
        showMessage(failure)
      }
      reloads++
    }
  }

  LazyColumn(
    Modifier.fillMaxSize(),
    contentPadding = PaddingValues(16.dp),
    verticalArrangement = Arrangement.spacedBy(8.dp),
  ) {
    item(key = "controls") {
      Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
          Column(Modifier.weight(1f)) {
            Text("Save history", style = MaterialTheme.typography.titleMedium)
            Text(
              "Kept only on this device, up to ${settings.history.maxEntries} entries. Turning it off keeps " +
                "existing entries; use Clear all to delete them. Incognito fields are never saved.",
              style = MaterialTheme.typography.bodySmall,
            )
          }
          Switch(
            checked = settings.history.enabled,
            onCheckedChange = { on -> editor.update { it.copy(history = it.history.copy(enabled = on)) } },
          )
        }
        Row(verticalAlignment = Alignment.CenterVertically) {
          SectionHeader("Dictations")
          Spacer(Modifier.weight(1f))
          TextButton(onClick = { confirmClear = true }, enabled = !entries.isNullOrEmpty()) { Text("Clear all") }
        }
      }
    }

    val list = entries
    when {
      list == null -> Unit
      list.isEmpty() -> item(key = "empty") { EmptyNote("No dictations yet.") }
      else -> items(list, key = { it.id }) { entry ->
        HistoryCard(
          entry = entry,
          onCopy = {
            copyToClipboard(context, entry.text)
            // Android 13+ shows its own confirmation.
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) showMessage("Copied.")
          },
          onDelete = { modify("Couldn't delete the entry.") { history.delete(entry.id) } },
        )
      }
    }
  }

  if (confirmClear) {
    AlertDialog(
      onDismissRequest = { confirmClear = false },
      title = { Text("Clear history?") },
      text = { Text("All saved dictations are deleted from this device.") },
      confirmButton = {
        TextButton(onClick = {
          confirmClear = false
          modify("Couldn't clear the history.") { history.clear() }
        }) {
          Text("Clear all")
        }
      },
      dismissButton = { TextButton(onClick = { confirmClear = false }) { Text("Cancel") } },
    )
  }
}

@Composable
private fun HistoryCard(entry: HistoryEntry, onCopy: () -> Unit, onDelete: () -> Unit) {
  Card(Modifier.fillMaxWidth()) {
    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
      Text(
        "${formatTimestamp(entry.timestampMs)} · ${engineLabel(entry.engine)} · ${formatSeconds(entry.durationMs)}",
        style = MaterialTheme.typography.labelMedium,
        color = MaterialTheme.colorScheme.outline,
      )
      Text(entry.text.ifEmpty { "(empty)" }, style = MaterialTheme.typography.bodyLarge)
      val outcome = entry.outcome
      if (outcome is InsertOutcome.CopiedOnly) {
        Text(
          "Copied to the clipboard only: ${outcome.reason}",
          style = MaterialTheme.typography.bodySmall,
          color = MaterialTheme.colorScheme.outline,
        )
      }
      Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
        TextButton(onClick = onCopy, enabled = entry.text.isNotEmpty()) { Text("Copy") }
        TextButton(onClick = onDelete) { Text("Delete") }
      }
    }
  }
}

private const val TAG = "HistoryScreen"

private val TIMESTAMP_FORMAT: DateTimeFormatter =
  DateTimeFormatter.ofLocalizedDateTime(FormatStyle.MEDIUM, FormatStyle.SHORT)

private fun formatTimestamp(epochMs: Long): String =
  TIMESTAMP_FORMAT.withLocale(Locale.getDefault()).format(Instant.ofEpochMilli(epochMs).atZone(ZoneId.systemDefault()))

private fun formatSeconds(ms: Long): String = String.format(Locale.getDefault(), "%.1f s", ms / 1000.0)

private fun engineLabel(engine: String): String = when (engine) {
  "local" -> "on device"
  "cloud" -> "cloud"
  else -> engine
}

private fun copyToClipboard(context: Context, text: String) {
  val clipboard = context.getSystemService(ClipboardManager::class.java) ?: return
  clipboard.setPrimaryClip(ClipData.newPlainText(context.getString(R.string.clip_label), text))
}
