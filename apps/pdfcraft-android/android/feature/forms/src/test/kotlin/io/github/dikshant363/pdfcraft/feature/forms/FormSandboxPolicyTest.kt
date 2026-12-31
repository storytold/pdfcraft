package io.github.dikshant363.pdfcraft.feature.forms

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Unit tests for [FormSandboxPolicy].
 * NOT RUNNABLE in this web container (no JDK / Gradle / Android SDK installed).
 */
class FormSandboxPolicyTest {

    @Test
    fun allowsSafeCalculationFormula() {
        val res = FormSandboxPolicy.inspectScript("ROUND(PROD(quantity, unitPrice), 2)")
        assertTrue(res.allowed)
    }

    @Test
    fun blocksHostAndPrototypeIdentifiers() {
        listOf(
            "fetch(\"https://example.com\")",
            "window.alert(1)",
            "eval(\"1+1\")",
            "constructor.prototype",
            "__proto__",
            "localStorage.getItem(\"x\")",
        ).forEach { expr ->
            val res = FormSandboxPolicy.inspectScript(expr)
            assertFalse("Expected blocked: $expr", res.allowed)
            assertEquals("BLOCKED_IDENTIFIER", res.blockedReason)
        }
    }

    @Test
    fun blocksDisallowedSyntaxCharacters() {
        assertFalse(FormSandboxPolicy.inspectScript("1; 2").allowed)
        assertFalse(FormSandboxPolicy.inspectScript("a[0]").allowed)
    }

    @Test
    fun detectsCircularFormCalculations() {
        val cycles = FormSandboxPolicy.detectCycles(
            mapOf(
                "total" to listOf("subtotal"),
                "subtotal" to listOf("total"),
                "qty" to emptyList(),
            )
        )
        assertTrue(cycles.isNotEmpty())
    }

    @Test
    fun sanitizesAttachmentFilenames() {
        val safe = FormSandboxPolicy.sanitizeAttachmentName("../../secret:note?.txt")
        assertFalse(safe.contains("/"))
        assertFalse(safe.contains(".."))
        assertFalse(safe.contains(":"))
        assertFalse(safe.contains("?"))
    }
}
