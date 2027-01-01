import { beforeEach, expect, it } from "vitest";
import { useSheetFocus } from "./focus";

const store = useSheetFocus;
const start = store.getState();
beforeEach(() => store.setState(start, true));
const said = (ref: string) => ({ parts: [{ ref, pins: [] }], caveat: undefined });

it("原理图和板子各报各的位号，合起来能点；一处没了，只有它有的那个就不再选中", () => {
  const { setRefs, show } = store.getState();
  setRefs("sheet", new Set(["U1", "R1"]));
  setRefs("board", new Set(["U1", "J1"]));
  expect([...store.getState().refs]).toEqual(["U1", "R1", "J1"]);
  show(["U1", "J1"], true);
  expect(store.getState().turn).toBe(0);
  setRefs("board", new Set());
  expect(store.getState().focus).toEqual(["U1"]);
  expect([...store.getState().refs]).toEqual(["U1", "R1"]);
});

it("发话时带哪一处说的器件：原理图有就用它的，没有才用板子的", () => {
  const { setPointing } = store.getState();
  setPointing("board", said("板"));
  expect(store.getState().pointing).toEqual(said("板"));
  setPointing("sheet", said("图"));
  expect(store.getState().pointing).toEqual(said("图"));
  setPointing("sheet", null);
  expect(store.getState().pointing).toEqual(said("板"));
  setPointing("board", null);
  expect(store.getState().pointing).toBeNull();
});
