// BYO API keys, encrypted with an Android Keystore key.
//
// - Key: AES-256, alias `openwispr_secrets`, AES/GCM/NoPadding, generated
//   inside the Keystore on first use. It never leaves the Keystore.
// - Storage: app-private SharedPreferences (`openwispr_secrets.xml`) holding
//   the Base64 ciphertext and IV of each secret. The secret's name is the GCM
//   associated data, so a ciphertext can't be moved to another slot.
// - androidx.security:security-crypto is deliberately not used (deprecated).
//
// Values are never logged, and the UI only ever asks [SecretStore.isSet].
// A secret that can't be decrypted (e.g. the Keystore key was lost after a
// device restore) is deleted and reads as unset.

package dev.openwispr.data

import android.content.Context
import android.content.SharedPreferences
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.util.Log
import dev.openwispr.core.ApiKeys
import java.security.GeneralSecurityException
import java.security.KeyStore
import java.security.UnrecoverableKeyException
import java.util.Base64
import javax.crypto.AEADBadTagException
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** The secrets the app stores. [prefName] is the storage slot and the GCM associated data. */
enum class Secret(val prefName: String) {
  OPENAI_API_KEY("openai_api_key"),
  ANTHROPIC_API_KEY("anthropic_api_key"),
}

/** A Keystore or storage failure. [message] is user-facing and never contains the secret. */
class SecretStoreException(message: String, cause: Throwable? = null) : Exception(message, cause)

/** Keystore-encrypted secret storage. Thread-safe; Keystore calls are IPC, so prefer a background thread. */
class SecretStore(context: Context) {
  private val prefs: SharedPreferences =
    context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

  /** The decrypted secret, or `null` if it is unset (or undecryptable, in which case it is deleted). */
  @Synchronized
  fun get(secret: Secret): String? {
    val ciphertext = prefs.getString(ctKey(secret), null) ?: return null
    val iv = prefs.getString(ivKey(secret), null) ?: return null
    return try {
      val key = existingKey() ?: throw UnrecoverableKeyException("the keystore key is gone")
      val cipher = Cipher.getInstance(TRANSFORMATION)
      cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(TAG_BITS, decode(iv)))
      cipher.updateAAD(secret.prefName.encodeToByteArray())
      cipher.doFinal(decode(ciphertext)).decodeToString()
    } catch (e: GeneralSecurityException) {
      if (e is AEADBadTagException || e is UnrecoverableKeyException || e is KeyPermanentlyInvalidatedException) {
        // The ciphertext can never be decrypted again.
        Log.w(TAG, "couldn't decrypt ${secret.prefName}; deleting it (${e.javaClass.simpleName})")
        remove(secret)
      } else {
        // Possibly transient (Keystore busy): keep the stored value.
        Log.w(TAG, "couldn't decrypt ${secret.prefName} (${e.javaClass.simpleName})")
      }
      null
    } catch (e: IllegalArgumentException) {
      // Corrupt Base64.
      Log.w(TAG, "stored ${secret.prefName} is corrupt; deleting it")
      remove(secret)
      null
    }
  }

  /** `true` if a value is stored (without decrypting it). */
  @Synchronized
  fun isSet(secret: Secret): Boolean = prefs.contains(ctKey(secret)) && prefs.contains(ivKey(secret))

  /**
   * Encrypts and stores [value], trimmed. A blank value removes the secret.
   *
   * @throws SecretStoreException if the Keystore fails or the value can't be saved.
   */
  @Synchronized
  fun set(secret: Secret, value: String) {
    val trimmed = value.trim()
    if (trimmed.isEmpty()) {
      remove(secret)
      return
    }
    val encrypted = try {
      val cipher = Cipher.getInstance(TRANSFORMATION)
      // The Keystore picks a random IV (randomized encryption is required by default).
      cipher.init(Cipher.ENCRYPT_MODE, existingKey() ?: createKey())
      cipher.updateAAD(secret.prefName.encodeToByteArray())
      cipher.doFinal(trimmed.encodeToByteArray()) to cipher.iv
    } catch (e: GeneralSecurityException) {
      Log.w(TAG, "couldn't encrypt ${secret.prefName} (${e.javaClass.simpleName})")
      throw SecretStoreException(ENCRYPT_FAILED, e)
    }
    val saved = prefs.edit()
      .putString(ctKey(secret), encode(encrypted.first))
      .putString(ivKey(secret), encode(encrypted.second))
      .commit()
    if (!saved) throw SecretStoreException(SAVE_FAILED)
  }

  /** Deletes [secret]. Removing an unset secret is fine. */
  @Synchronized
  fun remove(secret: Secret) {
    prefs.edit().remove(ctKey(secret)).remove(ivKey(secret)).apply()
  }

  /** The keys for :core's ProviderFactory, read now. */
  fun apiKeys(): ApiKeys = ApiKeys(openai = get(Secret.OPENAI_API_KEY), anthropic = get(Secret.ANTHROPIC_API_KEY))

  private fun keyStore(): KeyStore = KeyStore.getInstance(KEYSTORE).apply { load(null) }

  private fun existingKey(): SecretKey? = (keyStore().getEntry(KEY_ALIAS, null) as? KeyStore.SecretKeyEntry)?.secretKey

  private fun createKey(): SecretKey {
    val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE)
    generator.init(
      KeyGenParameterSpec.Builder(KEY_ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
        .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
        .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
        .setKeySize(KEY_BITS)
        .build(),
    )
    return generator.generateKey()
  }

  private companion object {
    const val TAG = "SecretStore"
    const val KEYSTORE = "AndroidKeyStore"
    const val KEY_ALIAS = "openwispr_secrets"
    const val PREFS_NAME = "openwispr_secrets"
    const val TRANSFORMATION = "AES/GCM/NoPadding"
    const val KEY_BITS = 256
    const val TAG_BITS = 128

    const val ENCRYPT_FAILED = "Couldn't encrypt the key with the Android Keystore."
    const val SAVE_FAILED = "Couldn't save the key."

    fun ctKey(secret: Secret) = "${secret.prefName}.ct"
    fun ivKey(secret: Secret) = "${secret.prefName}.iv"

    fun encode(bytes: ByteArray): String = Base64.getEncoder().encodeToString(bytes)
    fun decode(text: String): ByteArray = Base64.getDecoder().decode(text)
  }
}
