// The API keys tab. Keys are encrypted with the Android Keystore
// (SecretStore). This screen never reads a stored key back: it only asks
// SecretStore.isSet, and shows "Set" or "Not set".
//
// The entry field is masked and kept in plain `remember` (not
// rememberSaveable), so a typed key never lands in the saved-instance-state
// bundle. It is cleared after saving.

package dev.openwispr.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import dev.openwispr.data.Secret
import dev.openwispr.data.SecretStore
import dev.openwispr.data.SecretStoreException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private data class KeyInfo(val secret: Secret, val title: String, val usedFor: String)

private val KEYS = listOf(
  KeyInfo(Secret.OPENAI_API_KEY, "OpenAI", "Cloud speech to text, and AI cleanup with OpenAI."),
  KeyInfo(Secret.ANTHROPIC_API_KEY, "Anthropic", "AI cleanup with Claude."),
)

@Composable
fun ApiKeysScreen(secrets: SecretStore, showMessage: (String) -> Unit) {
  ScreenColumn {
    Text(
      "Bring your own keys. They are encrypted on this device and sent only to their provider. " +
        "A saved key is never shown again.",
      style = MaterialTheme.typography.bodyMedium,
    )
    KEYS.forEach { info -> ApiKeyCard(info, secrets, showMessage) }
  }
}

@Composable
private fun ApiKeyCard(info: KeyInfo, secrets: SecretStore, showMessage: (String) -> Unit) {
  val scope = rememberCoroutineScope()
  // null while loading. Keystore and prefs calls happen on IO.
  var isSet by remember { mutableStateOf<Boolean?>(null) }
  var draft by remember { mutableStateOf("") }
  var busy by remember { mutableStateOf(false) }

  LaunchedEffect(info.secret) {
    isSet = withContext(Dispatchers.IO) { secrets.isSet(info.secret) }
  }

  fun change(successMessage: String, action: () -> Unit) {
    busy = true
    scope.launch {
      try {
        withContext(Dispatchers.IO) { action() }
        draft = ""
        showMessage(successMessage)
      } catch (e: SecretStoreException) {
        showMessage(e.message ?: "Couldn't save the key.")
      } finally {
        isSet = withContext(Dispatchers.IO) { secrets.isSet(info.secret) }
        busy = false
      }
    }
  }

  Card(Modifier.fillMaxWidth()) {
    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
      Row(verticalAlignment = Alignment.CenterVertically) {
        Text(info.title, style = MaterialTheme.typography.titleMedium, modifier = Modifier.weight(1f))
        Text(
          when (isSet) {
            null -> "…"
            true -> "Set"
            false -> "Not set"
          },
          style = MaterialTheme.typography.labelLarge,
          color = if (isSet == true) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.outline,
        )
      }
      Text(info.usedFor, style = MaterialTheme.typography.bodySmall)
      OutlinedTextField(
        value = draft,
        onValueChange = { draft = it },
        label = { Text(if (isSet == true) "Replace key" else "API key") },
        singleLine = true,
        enabled = !busy,
        visualTransformation = PasswordVisualTransformation(),
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Password, autoCorrectEnabled = false),
        modifier = Modifier.fillMaxWidth(),
      )
      Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Button(
          onClick = {
            val value = draft
            change("${info.title} key saved.") { secrets.set(info.secret, value) }
          },
          enabled = !busy && draft.isNotBlank(),
        ) {
          Text("Save")
        }
        if (isSet == true) {
          TextButton(onClick = { change("${info.title} key removed.") { secrets.remove(info.secret) } }, enabled = !busy) {
            Text("Remove")
          }
        }
      }
    }
  }
}
