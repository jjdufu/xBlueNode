import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { isEnterSubmit, isImeComposing } from "./keyboard.ts";

describe("keyboard IME guards", () => {
  it("detects standard isComposing, nativeEvent.isComposing, keyCode 229, and Process key", () => {
    assert.equal(isImeComposing({ key: "Enter", isComposing: true }), true);
    assert.equal(
      isImeComposing({ key: "Enter", nativeEvent: { isComposing: true } }),
      true
    );
    assert.equal(
      isImeComposing({ key: "Enter", nativeEvent: { keyCode: 229 } }),
      true
    );
    assert.equal(isImeComposing({ key: "Process" }), true);
    assert.equal(
      isImeComposing({
        key: "Enter",
        isComposing: false,
        nativeEvent: { isComposing: false, keyCode: 13 },
      }),
      false
    );
  });

  it("blocks Shift+Enter by default, blocks IME composing, and enforces requireMod", () => {
    assert.equal(isEnterSubmit({ key: "Enter" }), true);
    assert.equal(isEnterSubmit({ key: "Enter", shiftKey: true }), false);
    assert.equal(
      isEnterSubmit({ key: "Enter", shiftKey: true }, { allowShift: true }),
      true
    );
    assert.equal(
      isEnterSubmit({ key: "Enter", nativeEvent: { isComposing: true } }),
      false
    );
    assert.equal(
      isEnterSubmit({ key: "Enter", nativeEvent: { keyCode: 229 } }),
      false
    );
    assert.equal(isEnterSubmit({ key: "Enter" }, { requireMod: true }), false);
    assert.equal(
      isEnterSubmit({ key: "Enter", metaKey: true }, { requireMod: true }),
      true
    );
    assert.equal(
      isEnterSubmit(
        { key: "Enter", ctrlKey: true, nativeEvent: { isComposing: true } },
        { requireMod: true }
      ),
      false
    );
  });
});
