package io.github.dikshant363.pdfcraft.feature.security

import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties

/**
 * Android Keystore & PDF security parity policy for PC-011 (Digital Signatures & PDF Security).
 *
 * Security invariants:
 * - Private signing keys generated via [buildSigningKeySpec] stay non-exportable inside the
 *   Android Keystore (StrongBox-backed when available on Android 9+, TEE fallback otherwise).
 * - Never writes private keys or document passwords to SharedPreferences, logs, or backups.
 * - Preserves original signed PDFs by enforcing copy-on-edit warnings.
 *
 * NOTE: This web container has no JDK, Gradle, or Android SDK installed, so Kotlin compilation
 * and JUnit execution are marked NOT RUNNABLE in this environment.
 */
object PdfSecurityKeystorePolicy {

    const val ANDROID_KEYSTORE_PROVIDER = "AndroidKeyStore"
    const val MIN_PASSWORD_LENGTH = 6
    const val MIN_BACKUP_PASSPHRASE_LENGTH = 8

    const val INTEROPERABILITY_DISCLOSURE =
        "External cross-vendor PKCS#7/PAdES interoperability testing has not been performed in this build; " +
            "certified standards compliance is not claimed until interoperability tests pass."

    enum class KeyAlgorithm(val keyPropertiesAlg: String, val keySizeBits: Int) {
        ECDSA_P256(KeyProperties.KEY_ALGORITHM_EC, 256),
        RSA_2048(KeyProperties.KEY_ALGORITHM_RSA, 2048),
    }

    data class PdfPermissions(
        val printLowRes: Boolean = true,
        val printHighRes: Boolean = true,
        val modifyContent: Boolean = false,
        val copyTextAndGraphics: Boolean = true,
        val modifyAnnotationsAndForms: Boolean = true,
        val fillFormFields: Boolean = true,
        val extractForAccessibility: Boolean = true,
        val assembleDocument: Boolean = false,
    )

    /**
     * Builds a non-exportable [KeyGenParameterSpec] for signing PDF digests in Android Keystore.
     * Callers setting [preferStrongBox] = true must catch StrongBoxUnavailableException and retry
     * with [preferStrongBox] = false to fall back to TEE hardware-backed storage.
     */
    fun buildSigningKeySpec(
        alias: String,
        algorithm: KeyAlgorithm = KeyAlgorithm.ECDSA_P256,
        requireUserAuth: Boolean = false,
        preferStrongBox: Boolean = true,
    ): KeyGenParameterSpec {
        require(alias.matches(Regex("^[A-Za-z0-9._-]{1,64}$"))) {
            "Keystore alias must be 1..64 alphanumeric, dot, underscore, or hyphen characters."
        }
        val builder = KeyGenParameterSpec.Builder(
            alias,
            KeyProperties.PURPOSE_SIGN or KeyProperties.PURPOSE_VERIFY,
        )
            .setKeySize(algorithm.keySizeBits)
            .setDigests(KeyProperties.DIGEST_SHA256)

        if (algorithm == KeyAlgorithm.RSA_2048) {
            builder.setSignaturePaddings(KeyProperties.SIGNATURE_PADDING_RSA_PKCS1)
        }
        if (requireUserAuth) {
            builder.setUserAuthenticationRequired(true)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                builder.setUserAuthenticationParameters(
                    0,
                    KeyProperties.AUTH_BIOMETRIC_STRONG or KeyProperties.AUTH_DEVICE_CREDENTIAL,
                )
            }
        }
        if (preferStrongBox && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            builder.setIsStrongBoxBacked(true)
        }
        return builder.build()
    }

    fun encodePermissions(perms: PdfPermissions): Int {
        var p = 0xFFFFF0C0.toInt()
        if (perms.printLowRes || perms.printHighRes) p = p or (1 shl 2)
        if (perms.modifyContent) p = p or (1 shl 3)
        if (perms.copyTextAndGraphics) p = p or (1 shl 4)
        if (perms.modifyAnnotationsAndForms) p = p or (1 shl 5)
        if (perms.fillFormFields) p = p or (1 shl 8)
        if (perms.extractForAccessibility) p = p or (1 shl 9)
        if (perms.assembleDocument) p = p or (1 shl 10)
        if (perms.printHighRes) p = p or (1 shl 11)
        return p
    }

    fun decodePermissions(rawP: Int): PdfPermissions = PdfPermissions(
        printLowRes = (rawP and (1 shl 2)) != 0,
        modifyContent = (rawP and (1 shl 3)) != 0,
        copyTextAndGraphics = (rawP and (1 shl 4)) != 0,
        modifyAnnotationsAndForms = (rawP and (1 shl 5)) != 0,
        fillFormFields = (rawP and (1 shl 8)) != 0,
        extractForAccessibility = (rawP and (1 shl 9)) != 0,
        assembleDocument = (rawP and (1 shl 10)) != 0,
        printHighRes = (rawP and (1 shl 11)) != 0,
    )

    fun modificationWarningIfSigned(pdfBytes: ByteArray): String? {
        if (pdfBytes.size < 10) return null
        val text = pdfBytes.toString(Charsets.ISO_8859_1)
        val hasSig = text.contains("/Type /Sig") || (text.contains("/ByteRange") && text.contains("/Contents <"))
        return if (hasSig) {
            "This PDF contains digital signatures. Modifications may invalidate existing signatures. Save edits to a copy to preserve the original signed document."
        } else {
            null
        }
    }

    fun isStrongPassword(password: String): Boolean =
        password.length >= MIN_PASSWORD_LENGTH &&
            password.any { it.isLetter() } &&
            password.any { it.isDigit() || !it.isLetterOrDigit() }
}
