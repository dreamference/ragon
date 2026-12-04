import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AdminLayout, AdminPage, AdminShell, ModeSwitch } from "../../AdminShell";
import { canAdmin, mockPrimary, type Session } from "../../transport";
import { ModelsController } from "./controller";
import { emptyForms, ModelsView } from "./ModelsPage";
import {
  downloadModelRequest,
  installAdapterRequest,
  parseAdaptersOverview,
  parseModelsOverview,
  switchModelRequest,
  syncModelRequest,
} from "./models";

const admin: Session = {
  reachable: true,
  accounts: true,
  local: false,
  signedIn: true,
  user: "sample-account",
  role: "admin",
  apiKey: false,
};
const noop = () => {};

describe("T15 Models and Adapters mounted through AdminShell", () => {
  it("renders Models through AdminShell with installed models, disk use, adapters and Show command", () => {
    const transport = mockPrimary({ models: true });
    const html = render(
      h(AdminShell, {
        session: admin,
        transport,
        initialArea: "models",
        modes: h(ModeSwitch, { view: "admin", admin: canAdmin(admin), select: noop }),
      }),
    );
    expect(html).toContain("<h1>Models on Primary</h1>");
    expect(html).toContain("Installed models and disk use");
    expect(html).toContain("Model and tensorizer caches use 116.8 GB on disk.");
    expect(html).toContain("Serving qwen3.8-27b-nvfp4-dflash2");
    expect(html).toContain("qwen3.8-27b-minima-nvfp4-dflash2");
    expect(html).toContain("qwen3.8-flash-next-nvfp4-mtp");
    expect(html).toContain("LoRA adapters");
    expect(html).toContain("rust-systems");
    expect(html).toContain("Signed by Dreamference");
    // Diffusion is switched off by default: its control stays absent (spec section 7.2).
    expect(html).not.toContain("Set diffusion model");
    for (const action of transport.catalogue(transport.primary).filter(item => item.area === "models")) {
      expect(html).toContain(action.label);
    }
    expect(html).toContain("Show command");
    // Other areas do not render the Models table.
    expect(render(h(AdminPage, { area: "server", node: transport.nodes[0], session: admin, transport, openJob: noop })))
      .not.toContain("Installed models and disk use");
  });

  it("shows phone layout with menu collapsed while keeping Models mounted in AdminLayout", () => {
    const transport = mockPrimary({ models: true });
    const html = render(h(AdminLayout, { session: admin, transport, modes: null, phone: true, initialArea: "models" }));
    expect(html).toContain('class="admin-menu" aria-expanded="false"');
    expect(html).toContain("<h1>Models on Primary</h1>");
    expect(html).toContain("Switch served model");
  });

  it("switches the served model only after the memory safety check and refuses when memory is insufficient", async () => {
    const transport = mockPrimary({ models: { availableMemoryGb: 48, totalMemoryGb: 128 } });
    const node = transport.nodes[0];
    const openedJobs: string[] = [];
    const controller = new ModelsController(transport, node, admin, id => openedJobs.push(id));
    await controller.load();

    // Flash-Next needs 100 GB; 48 GB free -> refused by the mocked memory check, model unchanged.
    await controller.dispatch("main-model.set", switchModelRequest(node.id, "qwen3.8-flash-next-nvfp4-mtp").inputs);
    expect(controller.state.alert).toContain(
      "Cannot switch to qwen3.8-flash-next-nvfp4-mtp: requires 100.0 GB free memory, 48.0 GB is available.",
    );
    expect(controller.state.overview?.configuredModel).toBe("qwen3.8-27b-nvfp4-dflash2");
    const refusedHtml = render(
      h(AdminShell, {
        session: admin,
        transport,
        initialArea: "models",
        modelsController: controller,
        modes: null,
      }),
    );
    expect(refusedHtml).toContain('role="alert"');
    expect(refusedHtml).toContain("requires 100.0 GB free memory, 48.0 GB is available");

    // Also refused when host safety check fails despite enough RAM.
    const unsafeTransport = mockPrimary({ models: { availableMemoryGb: 112, hostSafe: false } });
    const unsafeController = new ModelsController(unsafeTransport, unsafeTransport.nodes[0], admin, noop);
    await unsafeController.load();
    await unsafeController.dispatch("main-model.set", { modelName: "qwen3.8-27b-minima-nvfp4-dflash2" });
    expect(unsafeController.state.alert).toContain("host safety checks failed");
    expect(unsafeController.state.overview?.configuredModel).toBe("qwen3.8-27b-nvfp4-dflash2");

    // Minima needs 19 GB <= 48 GB free -> passes, updates configured model and notes server restart.
    await controller.dispatch("main-model.set", { modelName: "qwen3.8-27b-minima-nvfp4-dflash2" });
    expect(controller.state.alert).toBeUndefined();
    expect(controller.state.message).toContain("restart the server to use it");
    expect(controller.state.overview?.configuredModel).toBe("qwen3.8-27b-minima-nvfp4-dflash2");
    expect(openedJobs).toEqual([]);
  });

  it("downloads a model with byte progress in both ModelsPage and AdminLayout's job drawer", async () => {
    const transport = mockPrimary({ models: true });
    const node = transport.nodes[0];
    let lastJob = "";
    const controller = new ModelsController(transport, node, admin, id => {
      lastJob = id;
    });
    await controller.load();
    await controller.dispatch(
      "model.download",
      downloadModelRequest(node.id, { model: "qwen3.8-27b-minima-nvfp4-dflash2", tensorize: true }).inputs,
    );
    expect(lastJob).not.toBe("");
    const html = render(
      h(AdminLayout, {
        session: admin,
        transport,
        modes: null,
        phone: false,
        initialArea: "models",
        initialJobId: lastJob,
        modelsController: controller,
      }),
    );
    expect(html).toContain("Active downloads");
    expect(html).toContain("<progress");
    expect(html).toContain("(65%)");
    const downloaded = () => controller.state.overview?.models.find(
      m => m.name === "qwen3.8-27b-minima-nvfp4-dflash2",
    );
    expect(downloaded()?.onDisk).toBe(false);
    expect(transport.jobs(node.id)[0].fields?.checksum).toBeUndefined();
    await new Promise<void>(resolve => {
      const stop = transport.watchJobs!(() => { stop(); resolve(); });
    });
    await controller.load();
    expect(downloaded()?.onDisk).toBe(true);
    expect(transport.jobs(node.id)[0].fields?.checksum).toBe("verified");
    const completed = render(h(AdminLayout, {
      session: admin, transport, modes: null, phone: false, initialArea: "models", initialJobId: lastJob,
    }));
    expect(completed).toContain("<dt>Checksum</dt><dd>verified</dd>");
    expect(controller.state.overview?.models.find(m => m.name === "qwen3.8-27b-minima-nvfp4-dflash2")?.tensorized).toBe(true);
  });

  it("disables network actions and refuses them on an air-gapped node", async () => {
    const transport = mockPrimary({ models: { airgapped: true } });
    const node = transport.nodes[0];
    const html = render(h(AdminShell, { session: admin, transport, initialArea: "models", modes: null }));
    expect(html).toContain("This node is air-gapped.");
    const controller = new ModelsController(transport, node, admin, noop);
    await controller.load();
    await controller.dispatch("model.download", { all: true, tensorize: false });
    expect(controller.state.alert).toBe("This node is air-gapped.");
    await controller.dispatch("adapter.install", { name: "python-typing", thirdParty: false });
    expect(controller.state.alert).toBe("This node is air-gapped.");
  });

  it("syncs a downloaded model and signed adapters (never third-party ones) to another node", async () => {
    const transport = mockPrimary({ models: true });
    const primaryNode = transport.nodes[0];
    const memberNode = transport.nodes[1];
    const controller = new ModelsController(transport, primaryNode, admin, noop);
    await controller.load();

    // Install a third-party adapter on primary first (risky -> needs confirm).
    await controller.dispatch(
      "adapter.install",
      installAdapterRequest(primaryNode.id, { repo: "community/unverified-lora", commit: "a".repeat(40), confirmation: "unverified-lora", thirdParty: true }).inputs,
    );
    expect(controller.state.pending?.action.id).toBe("adapter.install");
    await controller.confirmPending("");
    expect(controller.state.adapters?.installed.map(a => a.name)).toEqual(["rust-systems", "unverified-lora"]);

    // Sync default model from primary to member.
    await controller.dispatch(
      "node.sync-model",
      syncModelRequest(primaryNode.id, memberNode.id, "qwen3.8-27b-nvfp4-dflash2").inputs,
    );
    expect(controller.state.fields?.bytesCopied).toBeGreaterThan(0);
    expect(controller.state.message).toContain("Copied qwen3.8-27b-nvfp4-dflash2 (18.4 GB) to Member.");

    const memberSnap = transport.modelsState!(memberNode.id)!;
    expect(memberSnap.overview.models.find(m => m.name === "qwen3.8-27b-nvfp4-dflash2")?.onDisk).toBe(true);
    // Signed adapter synced; unsigned third-party adapter stayed local.
    expect(memberSnap.adapters.installed.map(a => a.name)).toEqual(["rust-systems"]);
  });

  it("installs, verifies and removes adapters with step-up over the overlay and redacts hfToken", async () => {
    const transport = mockPrimary({ overlay: true, models: true });
    const node = transport.nodes[0];
    const controller = new ModelsController(transport, node, admin, noop);
    await controller.load();

    // Show command masks hfToken as <secret>.
    const formHtml = render(
      h(ModelsView, {
        node,
        peers: [transport.nodes[1]],
        actions: transport.catalogue(node.id).filter(a => a.area === "models"),
        jobs: [],
        picks: list => transport.picks(node.id, list),
        state: controller.state,
        forms: { ...emptyForms(), adapterRepo: "org/private-lora", adapterCommit: "a".repeat(40), adapterThirdParty: true, adapterToken: "hf_REAL_SECRET" },
        accounts: true,
        setForms: noop,
        dispatch: noop,
        openJob: noop,
        confirmPending: noop,
        cancelPending: noop,
      }),
    );
    const codes = Array.from(formHtml.matchAll(/<code>(.*?)<\/code>/g), m => m[1]).join("\n");
    expect(codes).not.toContain("hf_REAL_SECRET");
    expect(codes).toContain(`ragon-admin adapter install --repo org/private-lora@${"a".repeat(40)} --third-party --hf-token &lt;secret&gt;`);

    // Third-party install is risky: over overlay, first confirm gets stepUp required, then proof succeeds.
    await controller.dispatch("adapter.install", {
      repo: "org/private-lora",
      commit: "a".repeat(40),
      confirmation: "private-lora",
      thirdParty: true,
      hfToken: "hf_REAL_SECRET",
    });
    expect(controller.state.pending?.stepUp).toBe(false);
    await controller.confirmPending("");
    expect(controller.state.pending?.stepUp).toBe(true);
    const stepUpHtml = render(
      h(AdminPage, { area: "models", node, session: admin, transport, openJob: noop, modelsController: controller }),
    );
    expect(stepUpHtml).toContain("This action needs your password again.");
    expect(stepUpHtml).toContain('type="password"');
    await controller.confirmPending("admin-pass");
    expect(controller.state.pending).toBeUndefined();
    expect(controller.state.adapters?.installed.some(a => a.name === "private-lora" && a.trust === "third-party")).toBe(true);
    expect(JSON.stringify(transport.jobs(node.id))).not.toContain("hf_REAL_SECRET");
    expect(render(h(AdminPage, {
      area: "models", node, session: admin, transport, openJob: noop, modelsController: controller,
    }))).toContain("<dt>Checksum</dt>");

    // Verify runs directly (read).
    await controller.dispatch("adapter.verify", { name: "private-lora" });
    expect(controller.state.message).toBe("Verified 1 adapter(s).");

    // Remove is risky: over overlay, asks step-up password, then removes.
    await controller.dispatch("adapter.remove", { name: "private-lora" });
    expect(controller.state.pending?.action.id).toBe("adapter.remove");
    await controller.confirmPending("");
    expect(controller.state.pending?.stepUp).toBe(true);
    await controller.confirmPending("admin-pass");
    expect(controller.state.adapters?.installed.some(a => a.name === "private-lora")).toBe(false);
  });

  it("requires danger step-up for clear.model-cache and shows diffusion only when enabled", async () => {
    const transport = mockPrimary({ models: { diffusionEnabled: true } });
    const node = transport.nodes[0];
    const html = render(h(AdminShell, { session: admin, transport, initialArea: "models", modes: null }));
    expect(html).toContain("Set diffusion model");

    const controller = new ModelsController(transport, node, admin, noop);
    await controller.load();
    await controller.dispatch("clear.model-cache", {});
    expect(controller.state.pending?.action.id).toBe("clear.model-cache");
    const confirmHtml = render(
      h(AdminPage, { area: "models", node, session: admin, transport, openJob: noop, modelsController: controller }),
    );
    expect(confirmHtml).toContain("Delete all downloaded model weights and tensorizer files on Primary.");
    expect(confirmHtml).toContain('type="password"');
    await controller.confirmPending("admin-pass");
    expect(controller.state.overview?.diskBytes).toBe(0);
    expect(render(h(AdminPage, {
      area: "models", node, session: admin, transport, openJob: noop, modelsController: controller,
    }))).toContain("<dt>Bytes freed</dt>");
  });

  it("clears pending confirmations and ignores stale answers when switching target nodes", async () => {
    const base = mockPrimary({ models: true });
    let release = () => {};
    const gate = new Promise<void>(resolve => {
      release = resolve;
    });
    const slowTransport = {
      ...base,
      modelsState: undefined,
      async run(request: Parameters<typeof base.run>[0], token?: string) {
        const answer = await base.run(request, token);
        if (request.node === "primary" && request.action === "model.list") await gate;
        return answer;
      },
    };
    const controller = new ModelsController(slowTransport, base.nodes[0], admin, noop);
    const firstLoad = controller.load();
    await controller.dispatch("clear.tensorize-cache", {});
    expect(controller.state.pending?.action.id).toBe("clear.tensorize-cache");

    // Switch target node to Member before Primary's load finishes.
    controller.target(base.nodes[1], admin, slowTransport, noop);
    expect(controller.state.pending).toBeUndefined();
    expect(controller.state.nodeId).toBe("member");
    await controller.load();
    release();
    await firstLoad;
    expect(controller.state.nodeId).toBe("member");
    expect(controller.state.overview?.servedModel).toBeNull();
  });

  it("rejects malformed backend answers and strips unexpected fields", () => {
    expect(parseModelsOverview({ summary: "" })).toBeUndefined();
    expect(parseModelsOverview({ stepUp: "required", risk: "danger" })).toBeUndefined();
    expect(parseModelsOverview({ summary: "", fields: { models: [{}], diskBytes: 0, configuredModel: "m" } })).toBeUndefined();
    expect(parseAdaptersOverview({ summary: "", fields: { installed: [{ name: "a" }], available: [] } })).toBeUndefined();
    const parsed = parseAdaptersOverview({
      summary: "ok",
      fields: {
        installed: [
          {
            name: "rust",
            version: "1.0.0",
            repo: "dreamference/rust",
            rank: 16,
            trust: "dreamference",
            base_matches: true,
            extraSecret: "leak",
          },
        ],
        available: [{ name: "rust", extraSecret: "leak" }],
        base: { key: "qwen3.8-27b-nvfp4-dflash2" },
      },
    });
    expect(JSON.stringify(parsed)).not.toContain("leak");
  });
});
