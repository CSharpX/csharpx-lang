'use strict';

function frame(id, method, params) {
    const json = JSON.stringify({ jsonrpc: '2.0', id, method, params });
    return Buffer.from(`Content-Length: ${Buffer.byteLength(json)}\r\n\r\n${json}`);
}

async function* responses(stdout) {
    let input = Buffer.alloc(0);
    for await (const chunk of stdout) {
        input = Buffer.concat([input, chunk]);
        let separator;
        while ((separator = input.indexOf('\r\n\r\n')) >= 0) {
            const length = Number(input.toString('ascii', 0, separator).split(':')[1]);
            const end = separator + 4 + length;
            if (input.length < end) break;
            yield JSON.parse(input.toString('utf8', separator + 4, end));
            input = input.subarray(end);
        }
    }
}

module.exports = { frame, responses };
