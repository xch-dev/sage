import crossSpawn from 'cross-spawn';
import { agentCommand } from './run-command.mjs';

const [command, args] = agentCommand(process.argv[2], process.argv.slice(3));
const result = crossSpawn.sync(command, args, { stdio: 'inherit' });
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
