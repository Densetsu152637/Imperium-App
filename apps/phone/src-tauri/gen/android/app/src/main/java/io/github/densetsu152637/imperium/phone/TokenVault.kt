package io.github.densetsu152637.imperium.phone

import android.content.Context
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.util.Base64
import java.security.KeyStore
import javax.crypto.AEADBadTagException
import javax.crypto.Cipher
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * Reading the stored device tokens needs only a [Context], so the plugin ([TokenStore]) and the
 * background job ([ApprovalJob]) read them the same way. Writing stays in [TokenStore].
 */
internal object TokenVault {
  const val PREFERENCES = "device-tokens"
  const val KEYSTORE = "AndroidKeyStore"
  const val KEY_ALIAS = "imperium.phone.device-tokens"
  const val TRANSFORMATION = "AES/GCM/NoPadding"
  const val TAG_BITS = 128

  fun preferences(context: Context) = context.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE)

  fun storedKey(): SecretKey? {
    val keystore = KeyStore.getInstance(KEYSTORE).apply { load(null) }
    return keystore.getKey(KEY_ALIAS, null) as SecretKey?
  }

  /** The token of `computer`, or null when there is none or its key is gone. */
  fun load(context: Context, computer: String): String? {
    val stored = preferences(context).getString(computer, null) ?: return null
    val key = storedKey() ?: return null
    val (iv, ciphertext) = stored.split('.').map { Base64.decode(it, Base64.NO_WRAP) }
    return try {
      val cipher = Cipher.getInstance(TRANSFORMATION)
      cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(TAG_BITS, iv))
      cipher.updateAAD(computer.toByteArray(Charsets.UTF_8))
      String(cipher.doFinal(ciphertext), Charsets.UTF_8)
    } catch (_: AEADBadTagException) {
      null
    } catch (_: KeyPermanentlyInvalidatedException) {
      null
    }
  }
}
