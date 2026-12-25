function stdin_default(pi) {
  pi.on("model_select", async (event, ctx) => {
    const { model, previousModel, source } = event;
    const next = `${model.provider}/${model.id}`;
    const prev = previousModel ? `${previousModel.provider}/${previousModel.id}` : "none";
    if (source !== "restore") {
      ctx.ui.notify(`Model: ${next}`, "info");
    }
    ctx.ui.setStatus("model", `\u{1F916} ${model.id}`);
    console.log(`[model_select] ${prev} \u2192 ${next} (${source})`);
  });
}
export {
  stdin_default as default
};
