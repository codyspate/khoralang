// `/packages/index.json`: the package list for anything that prefers HTTP
// to cloning the index. The same data the pages render.
import data from '../../generated/packages.json';

export function GET() {
  return new Response(`${JSON.stringify(data, null, 2)}\n`, {
    headers: { 'Content-Type': 'application/json; charset=utf-8' },
  });
}
