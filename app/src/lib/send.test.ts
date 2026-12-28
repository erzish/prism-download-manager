import { describe, expect, it } from "vitest";
import { directLabel, pathName, transferEndpoint, type NetInterface } from "./send";

const cable: NetInterface = { name: "Ethernet", ip: "169.254.20.1", prefix: 16, kind: "wired", linkMbps: 500 };
const peer = { verified: true, ip: "169.254.45.3" };

describe("directLabel", () => {
  it("shows the negotiated cable rate only for a link-local peer", () => {
    expect(directLabel(peer, [cable])).toBe("Ethernet · 500 Mbps");
    expect(directLabel({ verified: true, ip: "192.168.1.2" }, [cable])).toBeUndefined();
    expect(directLabel(peer, [])).toBeUndefined();
    expect(directLabel({ ...peer, verified: false }, [cable])).toBeUndefined();
    expect(directLabel(peer, [{ ...cable, kind: "virtual" }])).toBeUndefined();
  });

  it("does not guess a speed for an unknown or ambiguous adapter", () => {
    expect(directLabel(peer, [{ ...cable, linkMbps: undefined }])).toBe("Ethernet");
    expect(directLabel(peer, [cable, { ...cable, ip: "169.254.11.2", linkMbps: 1000 }])).toBe("Ethernet");
  });
});

it("keeps an active transfer address independent of later discovery", () => {
  expect(transferEndpoint("169.254.45.3")).toBe("Ethernet · 169.254.45.3");
  expect(transferEndpoint("192.168.1.2")).toBe("192.168.1.2");
  expect(transferEndpoint()).toBe("");
});

it("reports the transfer path independently of another available adapter", () => {
  const wifi: NetInterface = { name: "Wi-Fi", ip: "192.168.0.20", prefix: 24, kind: "wifi" };
  expect(transferEndpoint("192.168.0.31", [wifi, cable])).toBe("Wi-Fi · 192.168.0.31");
  expect(pathName(peer.ip, [wifi, cable])).toBe("Ethernet");
  expect(pathName("192.168.0.31", [wifi, cable])).toBe("Wi-Fi");
  expect(pathName("192.168.1.69", [wifi, cable])).toBe("Локальная сеть");
  expect(pathName("192.168.0.31", [wifi, { ...wifi, kind: "wired" }])).toBe("Локальная сеть");
});
