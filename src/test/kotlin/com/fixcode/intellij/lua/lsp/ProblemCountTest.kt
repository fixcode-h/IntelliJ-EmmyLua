package com.fixcode.intellij.lua.lsp

import org.eclipse.lsp4j.DiagnosticSeverity
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ProblemCountTest {
    @Test
    fun hintsAndInformationAreNoProblems() {
        val count = ProblemCount.of(listOf(DiagnosticSeverity.Hint, DiagnosticSeverity.Information))
        assertTrue(count.isEmpty)
    }

    @Test
    fun countsErrorsAndWarningsAndTreatsMissingSeverityAsError() {
        val count = ProblemCount.of(
            listOf(DiagnosticSeverity.Error, null, DiagnosticSeverity.Warning, DiagnosticSeverity.Hint),
        )
        assertEquals(ProblemCount(2, 1), count)
        assertFalse(count.isEmpty)
        assertEquals(ProblemCount(3, 1), count + ProblemCount(1, 0))
    }
}
