import { useMemo, useState } from "react";
import { Lock, Plus, Trash2, Workflow } from "lucide-react";
import { useI18n } from "@/i18n";
import { isEnterSubmit } from "@/lib/keyboard";
import { usePrincipal } from "@/lib/permissions";
import type {
  NodeTypeSpec,
  StateMachineSpec,
  StateTransitionSpec,
} from "@/lib/api/xblue";
import {
  Badge,
  Button,
  EmptyState,
  Input,
  Select,
  Switch,
} from "@/components/ui/primitives";
import { cn } from "@/lib/utils";

export interface StateMachineEditorProps {
  nodeType: NodeTypeSpec;
  onChange: (nextStateMachine: StateMachineSpec | null) => void;
}

export function StateMachineEditor({
  nodeType,
  onChange,
}: StateMachineEditorProps) {
  const { tx } = useI18n();
  const { can } = usePrincipal();
  const canEdit = can("STUDIO_EDIT");

  const [newStateToken, setNewStateToken] = useState("");

  const stringAttrNames = useMemo(
    () =>
      nodeType.properties
        .filter(
          (p) =>
            p.kind === "ATTRIBUTE" &&
            p.data_type === "STRING" &&
            p.name.trim().length > 0
        )
        .map((p) => p.name),
    [nodeType.properties]
  );

  const actionNames = useMemo(
    () =>
      (nodeType.actions ?? [])
        .map((a) => a.name.trim())
        .filter((n) => n.length > 0),
    [nodeType.actions]
  );

  const sm = nodeType.state_machine ?? null;

  const handleToggleEnabled = (enabled: boolean) => {
    if (!canEdit) return;
    if (!enabled) {
      onChange(null);
      return;
    }
    const defaultProp = stringAttrNames[0] ?? "status";
    const defaultStates = ["ACTIVE", "FROZEN", "CLOSED"];
    onChange({
      state_property: defaultProp,
      states: defaultStates,
      initial_state: "ACTIVE",
      sim_protected_states: ["FROZEN"],
      transitions: [],
    });
  };

  const updateSm = (patch: Partial<StateMachineSpec>) => {
    if (!canEdit || !sm) return;
    onChange({
      ...sm,
      ...patch,
    });
  };

  const handleAddState = () => {
    if (!canEdit || !sm) return;
    const token = newStateToken.trim();
    if (!token || sm.states.includes(token)) {
      setNewStateToken("");
      return;
    }
    const nextStates = [...sm.states, token];
    updateSm({
      states: nextStates,
      initial_state: sm.initial_state || token,
    });
    setNewStateToken("");
  };

  const handleRemoveState = (token: string) => {
    if (!canEdit || !sm || sm.states.length <= 1) return;
    const nextStates = sm.states.filter((s) => s !== token);
    const nextInitial =
      sm.initial_state === token ? (nextStates[0] ?? "") : sm.initial_state;
    const nextProtected = (sm.sim_protected_states ?? []).filter(
      (s) => s !== token
    );
    const nextTransitions = sm.transitions
      .map((tr) => ({
        ...tr,
        from_states: tr.from_states.filter((s) => s !== token),
        to_state: tr.to_state === token ? (nextStates[0] ?? "") : tr.to_state,
      }))
      .filter((tr) => tr.from_states.length > 0 && tr.to_state.length > 0);
    updateSm({
      states: nextStates,
      initial_state: nextInitial,
      sim_protected_states: nextProtected,
      transitions: nextTransitions,
    });
  };

  const toggleProtectedState = (token: string) => {
    if (!canEdit || !sm) return;
    const current = sm.sim_protected_states ?? [];
    const next = current.includes(token)
      ? current.filter((s) => s !== token)
      : [...current, token];
    updateSm({ sim_protected_states: next });
  };

  const handleAddTransition = () => {
    if (!canEdit || !sm) return;
    const fromDefault = sm.states[0] ? [sm.states[0]] : [];
    const toDefault = sm.states[1] ?? sm.states[0] ?? "";
    const viaDefault = actionNames[0] ?? "transition_action";
    const next: StateTransitionSpec = {
      from_states: fromDefault,
      to_state: toDefault,
      via_action: viaDefault,
    };
    updateSm({ transitions: [...sm.transitions, next] });
  };

  const updateTransition = (
    idx: number,
    patch: Partial<StateTransitionSpec>
  ) => {
    if (!canEdit || !sm) return;
    updateSm({
      transitions: sm.transitions.map((tr, i) =>
        i === idx ? { ...tr, ...patch } : tr
      ),
    });
  };

  const toggleTransitionFromState = (idx: number, stateToken: string) => {
    if (!canEdit || !sm) return;
    const tr = sm.transitions[idx];
    if (!tr) return;
    const exists = tr.from_states.includes(stateToken);
    const nextFrom = exists
      ? tr.from_states.filter((s) => s !== stateToken)
      : [...tr.from_states, stateToken];
    if (nextFrom.length === 0) return;
    updateTransition(idx, { from_states: nextFrom });
  };

  const removeTransition = (idx: number) => {
    if (!canEdit || !sm) return;
    updateSm({
      transitions: sm.transitions.filter((_, i) => i !== idx),
    });
  };

  const propertyOptions = useMemo(() => {
    const set = new Set<string>(stringAttrNames);
    if (sm?.state_property) {
      set.add(sm.state_property);
    }
    return Array.from(set);
  }, [sm?.state_property, stringAttrNames]);

  return (
    <div className="space-y-3 text-xs" data-testid="state-machine-editor">
      <div className="flex items-center justify-between gap-2 rounded-md border border-border bg-muted/25 px-2.5 py-2">
        <div className="flex items-center gap-1.5 font-semibold">
          <Workflow className="h-3.5 w-3.5 text-xblue shrink-0" />
          <span>{tx("生命周期状态机", "State Machine")}</span>
        </div>
        <Switch
          data-testid="state-machine-enable-switch"
          checked={sm !== null}
          disabled={!canEdit}
          onCheckedChange={handleToggleEnabled}
          aria-label={tx("启用状态机", "Enable State Machine")}
        />
      </div>

      {!sm ? (
        <EmptyState
          title={tx("未启用状态机约束", "No state machine configured")}
          action={
            canEdit ? (
              <Button
                type="button"
                variant="outline"
                size="sm"
                data-testid="state-machine-init-btn"
                onClick={() => handleToggleEnabled(true)}
              >
                <Plus className="h-3.5 w-3.5" />
                {tx("启用状态机", "Enable")}
              </Button>
            ) : undefined
          }
        />
      ) : (
        <div className="space-y-3 rounded-md border border-border bg-muted/10 p-3">
          <div className="grid grid-cols-2 gap-2.5">
            <div>
              <label className="block font-medium mb-1">
                {tx("状态属性", "State Field")}
              </label>
              {propertyOptions.length > 0 ? (
                <Select
                  data-testid="state-machine-property-select"
                  value={sm.state_property}
                  disabled={!canEdit}
                  onChange={(e) =>
                    updateSm({ state_property: e.target.value })
                  }
                  className="h-8 w-full font-mono-tech"
                >
                  {propertyOptions.map((prop) => (
                    <option key={prop} value={prop}>
                      {prop}
                    </option>
                  ))}
                </Select>
              ) : (
                <Input
                  data-testid="state-machine-property-select"
                  value={sm.state_property}
                  disabled={!canEdit}
                  onChange={(e) =>
                    updateSm({ state_property: e.target.value })
                  }
                  placeholder="status"
                  className="h-8 font-mono-tech text-xs"
                />
              )}
            </div>

            <div>
              <label className="block font-medium mb-1">
                {tx("初始状态", "Initial State")}
              </label>
              <Select
                data-testid="state-machine-initial-select"
                value={sm.initial_state}
                disabled={!canEdit}
                onChange={(e) => updateSm({ initial_state: e.target.value })}
                className="h-8 w-full font-mono-tech"
              >
                {sm.states.map((st) => (
                  <option key={st} value={st}>
                    {st}
                  </option>
                ))}
              </Select>
            </div>
          </div>

          <div className="space-y-1.5" data-testid="state-machine-states-editor">
            <label className="block font-medium">
              {tx("合法状态集", "Valid States")}
            </label>
            <div className="flex flex-wrap gap-1.5">
              {sm.states.map((st) => (
                <span
                  key={st}
                  className="inline-flex items-center gap-1 rounded-md border border-border bg-background px-2 py-0.5 text-[11px] font-mono-tech"
                >
                  <span>{st}</span>
                  {st === sm.initial_state && (
                    <Badge variant="xblue" className="px-1 py-0 text-[9px]">
                      {tx("初态", "Init")}
                    </Badge>
                  )}
                  {canEdit && sm.states.length > 1 && (
                    <button
                      type="button"
                      onClick={() => handleRemoveState(st)}
                      aria-label={tx("移除状态", "Remove state")}
                      className="text-muted-foreground hover:text-red-500 cursor-pointer"
                    >
                      ×
                    </button>
                  )}
                </span>
              ))}
            </div>
            {canEdit && (
              <div className="flex items-center gap-1.5 pt-1">
                <Input
                  data-testid="state-machine-new-state-input"
                  value={newStateToken}
                  onChange={(e) => setNewStateToken(e.target.value)}
                  onKeyDown={(e) => {
                    if (isEnterSubmit(e, { allowShift: true })) {
                      e.preventDefault();
                      handleAddState();
                    }
                  }}
                  placeholder="ARCHIVED"
                  className="h-7 flex-1 font-mono-tech text-xs"
                />
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  data-testid="state-machine-add-state-btn"
                  onClick={handleAddState}
                >
                  <Plus className="h-3 w-3" />
                  {tx("添加", "Add")}
                </Button>
              </div>
            )}
          </div>

          <div
            className="space-y-1.5"
            data-testid="state-machine-protected-states"
          >
            <div className="flex items-center gap-1.5 font-medium">
              <Lock className="h-3 w-3 text-amber-500" />
              <span>{tx("推演保护锁定态", "Sim Protected States")}</span>
            </div>
            <div className="flex flex-wrap gap-1.5">
              {sm.states.map((st) => {
                const locked = (sm.sim_protected_states ?? []).includes(st);
                return (
                  <button
                    key={st}
                    type="button"
                    disabled={!canEdit}
                    data-testid={`state-machine-protect-${st}`}
                    onClick={() => toggleProtectedState(st)}
                    className={cn(
                      "inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-[11px] font-mono-tech transition-colors cursor-pointer disabled:opacity-50",
                      locked
                        ? "border-amber-500/60 bg-amber-500/12 text-amber-700 dark:text-amber-300 font-semibold"
                        : "border-border bg-background text-muted-foreground hover:text-foreground"
                    )}
                  >
                    {locked && <Lock className="h-2.5 w-2.5" />}
                    <span>{st}</span>
                  </button>
                );
              })}
            </div>
          </div>

          <div className="space-y-2 border-t border-border pt-2.5">
            <div className="flex items-center justify-between gap-2">
              <span className="font-medium">
                {tx("动作跃迁表", "Transitions")} ({sm.transitions.length})
              </span>
              {canEdit && (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  data-testid="state-machine-add-transition-btn"
                  onClick={handleAddTransition}
                >
                  <Plus className="h-3 w-3" />
                  {tx("新增跃迁", "Add")}
                </Button>
              )}
            </div>

            {sm.transitions.length === 0 ? (
              <div className="rounded border border-dashed border-border py-3 text-center text-[11px] text-muted-foreground">
                {tx("暂无状态跃迁规则", "No transitions defined")}
              </div>
            ) : (
              <div
                className="space-y-2"
                data-testid="state-machine-transitions-table"
              >
                {sm.transitions.map((tr, idx) => (
                  <div
                    key={idx}
                    data-testid={`state-transition-row-${idx}`}
                    className="rounded-md border border-border bg-background p-2.5 space-y-2"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-[11px] text-muted-foreground font-medium">
                        {tx("源状态", "From States")}
                      </span>
                      {canEdit && (
                        <button
                          type="button"
                          data-testid={`remove-transition-btn-${idx}`}
                          onClick={() => removeTransition(idx)}
                          aria-label={tx("删除跃迁", "Delete transition")}
                          className="text-muted-foreground hover:text-red-500 cursor-pointer"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      )}
                    </div>

                    <div className="flex flex-wrap gap-1">
                      {sm.states.map((st) => {
                        const active = tr.from_states.includes(st);
                        return (
                          <button
                            key={st}
                            type="button"
                            disabled={!canEdit}
                            onClick={() => toggleTransitionFromState(idx, st)}
                            className={cn(
                              "rounded border px-1.5 py-0.5 text-[11px] font-mono-tech cursor-pointer disabled:opacity-50",
                              active
                                ? "border-xblue bg-xblue-soft text-xblue font-medium"
                                : "border-border text-muted-foreground"
                            )}
                          >
                            {st}
                          </button>
                        );
                      })}
                    </div>

                    <div className="grid grid-cols-2 gap-2">
                      <div>
                        <label className="block text-[11px] text-muted-foreground mb-0.5">
                          {tx("目标态", "To State")}
                        </label>
                        <Select
                          data-testid={`transition-to-select-${idx}`}
                          value={tr.to_state}
                          disabled={!canEdit}
                          onChange={(e) =>
                            updateTransition(idx, { to_state: e.target.value })
                          }
                          className="h-7 w-full font-mono-tech"
                        >
                          {sm.states.map((st) => (
                            <option key={st} value={st}>
                              {st}
                            </option>
                          ))}
                        </Select>
                      </div>

                      <div>
                        <label className="block text-[11px] text-muted-foreground mb-0.5">
                          {tx("触发动作", "Via Action")}
                        </label>
                        {actionNames.length > 0 ? (
                          <Select
                            data-testid={`transition-action-input-${idx}`}
                            value={tr.via_action}
                            disabled={!canEdit}
                            onChange={(e) =>
                              updateTransition(idx, {
                                via_action: e.target.value,
                              })
                            }
                            className="h-7 w-full font-mono-tech"
                          >
                            {Array.from(
                              new Set([...actionNames, tr.via_action])
                            )
                              .filter(Boolean)
                              .map((act) => (
                                <option key={act} value={act}>
                                  {act}
                                </option>
                              ))}
                          </Select>
                        ) : (
                          <Input
                            data-testid={`transition-action-input-${idx}`}
                            value={tr.via_action}
                            disabled={!canEdit}
                            onChange={(e) =>
                              updateTransition(idx, {
                                via_action: e.target.value,
                              })
                            }
                            placeholder="freeze_node"
                            className="h-7 font-mono-tech text-xs"
                          />
                        )}
                      </div>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
