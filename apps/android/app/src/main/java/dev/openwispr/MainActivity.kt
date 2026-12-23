// The launcher Activity: onboarding, settings, dictionary, API keys and
// history, in Compose. This Activity is the only place Compose is used. The IME
// input view uses classic Views.
//
// - Navigation is a state-based tab switcher. The selected tab survives
//   rotation through rememberSaveable.
// - The Activity owns the RECORD_AUDIO launcher, because the keyboard opens
//   it with EXTRA_REQUEST_MIC to ask for the mic right away (an IME can't
//   request permissions itself).
// - Every store is shared with the IME: SettingsRepository and the model
//   downloads are process singletons. SecretStore and HistoryStore lock
//   internally, so a separate instance here is safe.

package dev.openwispr

import android.Manifest
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.PrimaryScrollableTabRow
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Tab
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import dev.openwispr.data.HistoryStore
import dev.openwispr.data.SecretStore
import dev.openwispr.data.SettingsRepository
import dev.openwispr.ime.DictationImeService
import dev.openwispr.ui.ApiKeysScreen
import dev.openwispr.ui.DictionaryScreen
import dev.openwispr.ui.HistoryScreen
import dev.openwispr.ui.ModelDownloads
import dev.openwispr.ui.OnboardingScreen
import dev.openwispr.ui.SettingsEditor
import dev.openwispr.ui.SettingsScreen
import dev.openwispr.ui.WarningCard
import java.io.File
import kotlinx.coroutines.launch

/** The stores the screens use. Cheap to create; the heavy parts are process singletons. */
class AppServices(context: Context) {
  val settings: SettingsRepository = SettingsRepository.get(context)
  val secrets: SecretStore = SecretStore(context)
  val downloads: ModelDownloads = ModelDownloads.get(context)

  /** Same file and settings source as the IME's store. */
  val history: HistoryStore =
    HistoryStore(File(context.filesDir, HistoryStore.FILE_NAME), settings = { settings.current.history })
}

/** The tabs, in display order. */
enum class Tab(val title: String) {
  SETUP("Setup"),
  SETTINGS("Settings"),
  DICTIONARY("Dictionary"),
  API_KEYS("API keys"),
  HISTORY("History"),
}

class MainActivity : ComponentActivity() {
  private lateinit var services: AppServices

  /** `true` after a denial the system won't ask about again, so the app settings are the only way. */
  private var micBlocked by mutableStateOf(false)

  private val micPermission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
    micBlocked = !granted && !shouldShowRequestPermissionRationale(Manifest.permission.RECORD_AUDIO)
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    enableEdgeToEdge()
    services = AppServices(this)

    setContent {
      OpenWisprTheme {
        OpenWisprApp(
          services = services,
          micBlocked = micBlocked,
          onRequestMic = ::requestMic,
        )
      }
    }

    // Only on a fresh start: after rotation the extra is still there, but it was already handled.
    if (savedInstanceState == null) handleMicRequest(intent)
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    setIntent(intent)
    handleMicRequest(intent)
  }

  /** The keyboard's "Grant microphone" button opens this Activity with [DictationImeService.EXTRA_REQUEST_MIC]. */
  private fun handleMicRequest(intent: Intent?) {
    if (intent?.getBooleanExtra(DictationImeService.EXTRA_REQUEST_MIC, false) == true) requestMic()
  }

  private fun requestMic() {
    val granted = checkSelfPermission(Manifest.permission.RECORD_AUDIO) == PackageManager.PERMISSION_GRANTED
    if (!granted) micPermission.launch(Manifest.permission.RECORD_AUDIO)
  }
}

@Composable
private fun OpenWisprTheme(content: @Composable () -> Unit) {
  val dark = isSystemInDarkTheme()
  val context = LocalContext.current
  val colors = when {
    Build.VERSION.SDK_INT >= Build.VERSION_CODES.S ->
      if (dark) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context)
    dark -> darkColorScheme()
    else -> lightColorScheme()
  }
  MaterialTheme(colorScheme = colors, content = content)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun OpenWisprApp(
  services: AppServices,
  micBlocked: Boolean,
  onRequestMic: () -> Unit,
) {
  var tab by rememberSaveable { mutableStateOf(Tab.SETUP) }
  val loaded by services.settings.loaded.collectAsStateWithLifecycle()
  val snackbar = remember { SnackbarHostState() }
  val scope = rememberCoroutineScope()
  val showMessage: (String) -> Unit = { message -> scope.launch { snackbar.showSnackbar(message) } }
  val editor = remember(services, scope) { SettingsEditor(services.settings, scope, showMessage) }

  Scaffold(
    topBar = {
      Column {
        TopAppBar(title = { Text("OpenWispr") })
        PrimaryScrollableTabRow(selectedTabIndex = tab.ordinal, edgePadding = 8.dp) {
          Tab.entries.forEach { entry ->
            Tab(selected = tab == entry, onClick = { tab = entry }, text = { Text(entry.title) })
          }
        }
      }
    },
    snackbarHost = { SnackbarHost(snackbar) },
  ) { padding ->
    Column(
      Modifier
        .fillMaxSize()
        .padding(padding)
        .imePadding(),
    ) {
      loaded.warning?.let { warning ->
        WarningCard(warning.message, Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp))
      }
      Box(Modifier.fillMaxSize()) {
        val settings = loaded.settings
        when (tab) {
          Tab.SETUP -> OnboardingScreen(
            settings = settings,
            downloads = services.downloads,
            editor = editor,
            micBlocked = micBlocked,
            onRequestMic = onRequestMic,
            showMessage = showMessage,
          )
          Tab.SETTINGS -> SettingsScreen(settings = settings, editor = editor)
          Tab.DICTIONARY -> DictionaryScreen(settings = settings, editor = editor, showMessage = showMessage)
          Tab.API_KEYS -> ApiKeysScreen(secrets = services.secrets, showMessage = showMessage)
          Tab.HISTORY -> HistoryScreen(
            history = services.history,
            settings = settings,
            editor = editor,
            showMessage = showMessage,
          )
        }
      }
    }
  }
}
