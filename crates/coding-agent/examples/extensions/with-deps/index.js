import ms from "ms";
import { Type } from "typebox";
function stdin_default(pi) {
  pi.registerTool({
    name: "parse_duration",
    label: "Parse Duration",
    description: "Parse a human-readable duration string (e.g., '2 days', '1h', '5m') to milliseconds",
    parameters: Type.Object({
      duration: Type.String({ description: "Duration string like '2 days', '1h', '5m'" })
    }),
    execute: async (_toolCallId, params) => {
      const result = ms(params.duration);
      if (result === void 0) {
        throw new Error(`Invalid duration: "${params.duration}"`);
      }
      return {
        content: [{ type: "text", text: `${params.duration} = ${result} milliseconds` }],
        details: {}
      };
    }
  });
}
export {
  stdin_default as default
};
