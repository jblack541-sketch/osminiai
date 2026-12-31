package org.osminiai.mini

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PhoneChatParserTest {
    @Test
    fun parsesUnifiedAgentsListWithBuiltinAndTeam() {
        val json = """
            {
              "ok": true,
              "phone_control_allowed": false,
              "private_agents_hidden": 1,
              "agents": [
                {
                  "id": "ag-1",
                  "kind": "builtin",
                  "name": "Workspace Assistant",
                  "description": "Helps with files",
                  "model": "reason-smart",
                  "private": false,
                  "busy": false,
                  "status": "ready",
                  "needs_you": false,
                  "last_line": "Done!"
                },
                {
                  "id": "e2e-bot",
                  "kind": "team",
                  "name": "e2e-bot",
                  "status": "needs_you",
                  "needs_you": true,
                  "last_line": "Can I proceed?"
                }
              ]
            }
        """.trimIndent()
        val res = PhoneChatParser.parseUnifiedAgents(json)
        assertFalse(res.phoneControlAllowed)
        assertEquals(1, res.privateAgentsHidden)
        assertEquals(2, res.agents.size)
        assertTrue(res.agents[0].isBuiltin)
        assertEquals("W", res.agents[0].initial)
        assertTrue(res.agents[1].isTeam)
        assertTrue(res.agents[1].needsYou)
    }

    @Test
    fun parsesBuiltinSnapshotWithMediaApprovalAndChoiceCard() {
        val json = """
            {
              "ok": true,
              "agent": { "id": "ag-1", "name": "Picture Helper", "private": false, "busy": false },
              "messages": [
                { "role": "user", "content": "Make a sunset" },
                {
                  "role": "assistant",
                  "content": "Here is your sunset.",
                  "media_items": [
                    { "name": "sunset.png", "path": "out/sunset.png", "image": true, "video": false, "url": "/api/phone/chat/media?path=out%2Fsunset.png" }
                  ]
                }
              ],
              "pending_approval": {
                "id": "ap-9",
                "tool": "write_file",
                "summary": "Save notes.txt"
              },
              "media_choices": [
                {
                  "category": "image",
                  "prompt": "a red fox",
                  "message": "Pick a provider",
                  "found_workflows": [
                    { "name": "api_t2i", "path": "/wf/api_t2i.json", "kind": "image", "format": "api", "auto_usable": true }
                  ],
                  "paid_providers": [
                    { "id": "openrouter", "name": "OpenRouter", "price_hint": "~$0.02 per image" }
                  ]
                }
              ],
              "media_jobs": [
                { "job_id": "job-1", "status": "completed", "category": "image", "model_id": "comfyui" }
              ]
            }
        """.trimIndent()
        val snap = PhoneChatParser.parseBuiltinSnapshot(json)
        assertEquals("Picture Helper", snap.agent.name)
        assertEquals(2, snap.messages.size)
        assertEquals(1, snap.messages[1].mediaItems.size)
        assertTrue(snap.messages[1].mediaItems[0].image)
        assertNotNull(snap.pendingApproval)
        assertEquals("write_file", snap.pendingApproval!!.tool)
        assertEquals(1, snap.mediaChoices.size)
        assertEquals(2, snap.mediaChoices[0].options.size)
        assertFalse(snap.mediaChoices[0].options[0].paid)
        assertTrue(snap.mediaChoices[0].options[1].paid)
    }

    @Test
    fun parsesWatchItems() {
        val json = """
            {
              "ok": true,
              "items": [
                { "id": "ag-1", "name": "Workspace Assistant", "kind": "builtin", "status": "working", "current_step": "Reading files", "busy": true, "needs_attention": false }
              ]
            }
        """.trimIndent()
        val items = PhoneChatParser.parseWatch(json)
        assertEquals(1, items.size)
        assertEquals("Working", if (items[0].status == "working") "Working" else "Other")
        assertTrue(items[0].busy)
    }
}